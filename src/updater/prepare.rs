//! The launcher (UI process) side of an update: `PrepareGameUpdateAsync` and
//! `DownloadAndStartUpdateAsync`, repair (the same flow) and the Easy
//! Anti-Cheat setup download.

use super::{
    AREA, Cancel, ManifestCheck, Progress, UpdateClient, UpdateError, UpdateManifest,
    apply::{ApplyRequest, Mode},
    diskspace::{self, FreeSpace, SystemFreeSpace},
    extract,
    helper::{self, Elevator},
    plan,
    runtime::{self, RuntimePackage},
};
use crate::{
    platform::{fsutil, log, vcruntime::RuntimeAction},
    settings::config::UpdaterSettings,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

/// `<staging>\staged.json`: what a prepared staging folder holds, so a kept one (a declined
/// UAC prompt) can be verified again before it is reused.
pub const STAGED_RECORD: &str = "staged.json";
const STAGED_RECORD_LIMIT: u64 = 4 * 1024;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct StagedRecord {
    /// The release identity the payload was extracted for.
    identity: String,
    /// The verified package's SHA-256 (upper-case hex) and size, from the manifest.
    sha256: String,
    size: u64,
    /// [`payload_digest`] right after the extraction.
    payload: String,
}

/// SHA-256 over the payload tree: every entry's relative path (sorted, `/`-separated), its kind
/// and, for files, the SHA-256 of its bytes. Any link makes it fail (a payload never has one).
fn payload_digest(payload: &Path) -> std::io::Result<String> {
    if fsutil::is_reparse_point(payload)? {
        return Err(std::io::Error::other("the payload is a link"));
    }
    let mut entries: Vec<(String, Option<String>)> = Vec::new();
    plan::walk_tree(
        payload,
        &|_| std::io::Error::other("the payload contains a link"),
        &mut |path, is_dir| {
            let relative = path
                .strip_prefix(payload)
                .map_err(std::io::Error::other)?
                .to_string_lossy()
                .replace('\\', "/");
            let hash = if is_dir {
                None
            } else {
                Some(fsutil::sha256_file_hex_upper(path)?)
            };
            entries.push((relative, hash));
            Ok(())
        },
    )?;
    entries.sort();
    let mut hasher = Sha256::new();
    for (path, file) in entries {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(file.as_deref().unwrap_or("dir").as_bytes());
        hasher.update(b"\n");
    }
    Ok(fsutil::hex_upper(&hasher.finalize()))
}

fn staged_record(
    check: &ManifestCheck,
    settings: &UpdaterSettings,
    payload: String,
) -> StagedRecord {
    StagedRecord {
        identity: check.manifest.release_identity(settings),
        sha256: check.manifest.sha256.to_ascii_uppercase(),
        size: check.manifest.size,
        payload,
    }
}

/// A kept staging folder for this release, verified again: strictly inside `temp_root` with
/// no link on it, its record names this release (identity, package SHA-256 and size) and the
/// payload's digest matches the record. The helper copy is refreshed from `current_exe`.
/// Anything else is deleted (when it is a staging folder of this launcher) and `None` is returned.
pub fn reuse(
    temp_root: &Path,
    staging: &Path,
    check: &ManifestCheck,
    settings: &UpdaterSettings,
    current_exe: &Path,
) -> Option<Prepared> {
    if !fsutil::is_strictly_within(temp_root, staging) {
        return None;
    }
    let verified = (|| {
        if fsutil::is_reparse_point(staging).ok()? || !staging.is_dir() {
            return None;
        }
        let bytes = fsutil::read_limited(&staging.join(STAGED_RECORD), STAGED_RECORD_LIMIT).ok()?;
        let recorded: StagedRecord = serde_json::from_slice(&bytes).ok()?;
        let payload = payload_digest(&staging.join("payload")).ok()?;
        (recorded == staged_record(check, settings, payload)).then_some(recorded.identity)
    })();
    let Some(identity) = verified else {
        log::info(
            AREA,
            "The kept update download cannot be reused; downloading again",
        );
        delete_staging(temp_root, staging);
        return None;
    };
    match copy_helper(staging, current_exe) {
        Ok(helper) => Some(Prepared {
            staging: staging.to_path_buf(),
            helper,
            identity,
        }),
        Err(error) => {
            log::warning(
                AREA,
                &format!("The kept update download cannot be reused: {error}"),
            );
            delete_staging(temp_root, staging);
            None
        }
    }
}

/// The free-space check before an update downloads anything.
#[derive(Clone, Copy)]
pub struct SpaceCheck<'a> {
    pub probe: &'a dyn FreeSpace,
    /// The game folder: the payload is copied there.
    pub game_dir: &'a Path,
}

impl SpaceCheck<'_> {
    /// `download`: the package and its payload still go to the staging folder.
    fn ensure(
        &self,
        manifest: &UpdateManifest,
        temp_root: &Path,
        download: bool,
    ) -> Result<(), UpdateError> {
        let needs =
            diskspace::update_needs(manifest.size, download.then_some(temp_root), self.game_dir);
        diskspace::ensure(self.probe, &needs)
    }
}

/// [`prepare`], unless `kept` (the staging of an attempt whose UAC prompt was declined) is the
/// same release and verifies again ([`reuse`]): then nothing is downloaded. With `space`, the
/// free space is checked first (the game volume only for a reused download) and a short volume
/// stops it with [`UpdateError::NotEnoughSpace`] before anything is downloaded.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_or_reuse(
    client: &UpdateClient,
    check: &ManifestCheck,
    settings: &UpdaterSettings,
    temp_root: &Path,
    current_exe: &Path,
    kept: Option<&Path>,
    space: Option<&SpaceCheck<'_>>,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<Prepared, UpdateError> {
    if let Some(kept) = kept {
        progress(Progress::Verifying);
        let (root, staging, check_copy, settings_copy, exe) = (
            temp_root.to_path_buf(),
            kept.to_path_buf(),
            check.clone(),
            settings.clone(),
            current_exe.to_path_buf(),
        );
        let reused = tokio::task::spawn_blocking(move || {
            reuse(&root, &staging, &check_copy, &settings_copy, &exe)
        })
        .await
        .map_err(|e| UpdateError::Io(std::io::Error::other(e)))?;
        cancel.check()?;
        if let Some(prepared) = reused {
            if let Some(space) = space {
                space.ensure(&check.manifest, temp_root, false)?;
            }
            log::info(AREA, "Reusing the verified update download");
            return Ok(prepared);
        }
    }
    if let Some(space) = space {
        space.ensure(&check.manifest, temp_root, true)?;
    }
    prepare(
        client,
        check,
        settings,
        temp_root,
        current_exe,
        progress,
        cancel,
    )
    .await
}

/// A downloaded, verified and extracted update with its helper copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub staging: PathBuf,
    pub helper: PathBuf,
    pub identity: String,
}

/// The name start of every staging folder and partial download of this launcher in the temp root.
pub const STAGING_PREFIX: &str = "genonline-";

/// A fresh `<temp root>\genonline-<token>` staging folder path (`AppPaths::temp_root`).
pub fn new_staging(temp_root: &Path) -> PathBuf {
    temp_root.join(format!("{STAGING_PREFIX}{}", fsutil::unique_token()))
}

/// `%LOCALAPPDATA%\genonline\Updates`, where older launchers staged updates.
pub fn old_updates_dir(local_root: &Path) -> PathBuf {
    local_root.join("Updates")
}

/// Removes the old `Updates` folder at start. A link there is never followed: an `Updates` link
/// stays, and links inside it are removed as links.
pub fn remove_old_updates(local_root: &Path) {
    let updates = old_updates_dir(local_root);
    let plain = fs::symlink_metadata(&updates).is_ok_and(|m| m.is_dir())
        && !fsutil::is_reparse_point(&updates).unwrap_or(true);
    if plain && let Err(error) = fs::remove_dir_all(&updates) {
        log::info(
            AREA,
            &format!("{} stays until the next start: {error}", updates.display()),
        );
    }
}

/// `TryDeleteStagingDirectory`: only a `genonline-` folder directly in the temp root is deleted.
pub fn delete_staging(temp_root: &Path, staging: &Path) {
    let ours = staging.parent() == Some(temp_root)
        && staging
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(STAGING_PREFIX));
    if ours && fsutil::is_strictly_within(temp_root, staging) && staging.is_dir() {
        let _ = fs::remove_dir_all(staging);
    }
}

/// Removes staging folders left by earlier tasks. A folder whose helper is still running cannot
/// be deleted and is skipped.
pub fn cleanup_stale(temp_root: &Path) {
    let Ok(entries) = fs::read_dir(temp_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_plain_dir = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
            && !fsutil::is_reparse_point(&path).unwrap_or(true);
        if is_plain_dir {
            delete_staging(temp_root, &path);
        }
    }
}

/// `PrepareGameUpdateAsync`: staging folder `<temp>\genonline-<token>` with `package.zip`,
/// `payload\` and `helper\genonline_launcher.exe` (a copy of `current_exe`). Everything is removed again
/// on failure or cancellation.
pub async fn prepare(
    client: &UpdateClient,
    check: &ManifestCheck,
    settings: &UpdaterSettings,
    temp_root: &Path,
    current_exe: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<Prepared, UpdateError> {
    let identity = check.manifest.release_identity(settings);
    let staging = new_staging(temp_root);
    fs::create_dir_all(&staging)?;
    let result = async {
        let archive = staging.join("package.zip");
        // Outside the staging folder, so a failed attempt's partial download survives the
        // staging clean-up and the next attempt resumes it.
        let partial = partial_download(temp_root, &check.manifest);
        discard_other_partials(temp_root, &partial);
        client
            .download_via(
                &check.manifest,
                Some(&check.source),
                &archive,
                &partial,
                progress,
                cancel,
            )
            .await?;
        progress(Progress::Verifying);
        let (zip, payload, token) = (archive.clone(), staging.join("payload"), cancel.clone());
        tokio::task::spawn_blocking(move || extract::extract_safely(&zip, &payload, &token))
            .await
            .map_err(|e| UpdateError::Io(std::io::Error::other(e)))??;
        let _ = fs::remove_file(&archive);
        cancel.check()?;
        // What was verified, for a reuse after a declined prompt.
        let payload_dir = staging.join("payload");
        let digest = tokio::task::spawn_blocking(move || payload_digest(&payload_dir))
            .await
            .map_err(|e| UpdateError::Io(std::io::Error::other(e)))??;
        let record = serde_json::to_vec_pretty(&staged_record(check, settings, digest))
            .map_err(|e| UpdateError::Io(std::io::Error::other(e)))?;
        fsutil::atomic_write(&staging.join(STAGED_RECORD), &record)?;
        let helper = copy_helper(&staging, current_exe)?;
        Ok(Prepared {
            staging: staging.clone(),
            helper,
            identity: identity.clone(),
        })
    }
    .await;
    if result.is_err() {
        delete_staging(temp_root, &staging);
    }
    result
}

const PARTIAL_PREFIX: &str = "genonline-package-";
const PARTIAL_SUFFIX: &str = ".zip.partial";

/// `<temp>\genonline-package-<first 16 hex digits of the SHA-256>.zip.partial`: where a game package
/// download is streamed (its record says which release it belongs to, `client::download_via`).
pub fn partial_download(temp_root: &Path, manifest: &UpdateManifest) -> PathBuf {
    let sha = manifest.sha256.to_ascii_uppercase();
    let key: String = sha
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(16)
        .collect();
    temp_root.join(format!("{PARTIAL_PREFIX}{key}{PARTIAL_SUFFIX}"))
}

/// Removes partial downloads (and their records) of other releases from the temp root.
fn discard_other_partials(temp_root: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(temp_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let is_partial = name.starts_with(PARTIAL_PREFIX)
            && (name.ends_with(PARTIAL_SUFFIX) || name.ends_with(".zip.partial.json"));
        let ours = path
            .file_name()
            .zip(keep.file_name())
            .is_some_and(|(a, b)| {
                a.to_string_lossy()
                    .to_ascii_lowercase()
                    .starts_with(&b.to_string_lossy().to_ascii_lowercase())
            });
        if is_partial && !ours && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Copies `current_exe` to `<staging>\helper\genonline_launcher.exe`.
fn copy_helper(staging: &Path, current_exe: &Path) -> Result<PathBuf, UpdateError> {
    let helper_dir = staging.join("helper");
    fs::create_dir_all(&helper_dir)?;
    let helper = helper_dir.join(crate::game::paths::installed_exe_name());
    fs::copy(current_exe, &helper)?;
    Ok(helper)
}

/// Stages a runtime-only run (no game update pending): `<temp>\genonline-<token>` with the
/// verified redistributable in `runtime\` and `helper\genonline_launcher.exe`, a copy of
/// `current_exe`. Everything is removed again on failure or cancellation.
pub async fn prepare_runtime(
    http: &reqwest::Client,
    package: &RuntimePackage,
    temp_root: &Path,
    current_exe: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<Prepared, UpdateError> {
    let staging = new_staging(temp_root);
    fs::create_dir_all(&staging)?;
    let result = async {
        runtime::stage(http, package, &staging, progress, cancel).await?;
        cancel.check()?;
        let helper = copy_helper(&staging, current_exe)?;
        Ok(Prepared {
            staging: staging.clone(),
            helper,
            identity: "runtime".to_owned(),
        })
    }
    .await;
    if result.is_err() {
        delete_staging(temp_root, &staging);
    }
    result
}

/// Starts the prepared helper elevated with `args`. A declined prompt or a failed start deletes
/// the staging folder unless `keep_staging` is set (a game update keeps its verified download for the
/// retry, and the start-up clean-up removes it otherwise).
fn launch_helper(
    prepared: &Prepared,
    args: &[OsString],
    elevator: &dyn Elevator,
    temp_root: &Path,
    keep_staging: bool,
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
            if !keep_staging {
                delete_staging(temp_root, &prepared.staging);
            }
            if error.raw_os_error() == Some(crate::platform::shell::ERROR_CANCELLED) {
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
    temp_root: &Path,
) -> Result<(), UpdateError> {
    let args = helper::install_runtime_arguments(
        &prepared.staging,
        action,
        restart_executable,
        parent_pid,
        data_dir,
    );
    launch_helper(prepared, &args, elevator, temp_root, false)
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
    temp_root: &Path,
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
        temp_root,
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
    temp_root: &Path,
) -> Result<(), UpdateError> {
    require_target(target)?;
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
    launch_helper(prepared, &args, elevator, temp_root, false)
}

/// How the launcher starts the elevated helper for a game update or repair.
#[derive(Clone, Copy, Debug)]
pub struct UpdateHelper<'a> {
    pub target: &'a Path,
    pub documents: &'a Path,
    pub install_eac: bool,
    /// EOS P2P on: the EOS plugin is installed even when its folder is missing.
    pub install_eos: bool,
    pub play_after: bool,
    pub runtime: Option<RuntimeAction>,
    pub restart_executable: &'a Path,
    pub parent_pid: u32,
    pub data_dir: Option<&'a Path>,
    /// A repair: the helper sets an unusable journal aside (`--set-aside-journal`).
    pub set_aside_journal: bool,
}

/// The launcher's helper start for a game update or repair: like [`start_helper_with_runtime`],
/// but a declined prompt or a failed start keeps the verified staging folder, so Retry reuses
/// it ([`prepare_or_reuse`]) instead of downloading again. Blocks while the UAC
/// prompt is open, so call it off the UI thread.
pub fn start_update_helper(
    prepared: &Prepared,
    launch: &UpdateHelper<'_>,
    elevator: &dyn Elevator,
    temp_root: &Path,
) -> Result<(), UpdateError> {
    require_target(launch.target)?;
    let request = ApplyRequest {
        staging: prepared.staging.clone(),
        target: launch.target.to_path_buf(),
        documents: launch.documents.to_path_buf(),
        version: prepared.identity.clone(),
        install_eac: launch.install_eac,
        install_eos: launch.install_eos,
        mode: Mode::Interactive,
    };
    let mut args = helper::apply_arguments_with_runtime(
        &request,
        launch.restart_executable,
        launch.parent_pid,
        launch.data_dir,
        launch.play_after,
        launch.runtime,
    );
    if launch.set_aside_journal {
        args.extend(helper::set_aside_journal_arguments());
    }
    launch_helper(prepared, &args, elevator, temp_root, true)
}

/// Refuses an update without a game folder before the helper starts: it would fail at its
/// arguments with nothing the player can act on.
pub fn require_target(target: &Path) -> Result<(), UpdateError> {
    if target.as_os_str().is_empty() {
        return Err(UpdateError::NoGameFolder);
    }
    Ok(())
}

/// The request the launcher applies itself (`inprocess`) for a prepared update: the same one the
/// helper would get.
pub fn apply_request(
    prepared: &Prepared,
    target: &Path,
    documents: &Path,
    install_eos: bool,
) -> ApplyRequest {
    ApplyRequest {
        staging: prepared.staging.clone(),
        target: target.to_path_buf(),
        documents: documents.to_path_buf(),
        version: prepared.identity.clone(),
        install_eac: false,
        install_eos,
        mode: Mode::Interactive,
    }
}

/// `DownloadEasyAntiCheatSetupAsync`: downloads and verifies the full package into
/// `<temp>\GeneralsOnline-EAC-<token>`, extracts only the setup entry and moves it to
/// `destination` (`EacLocations::cached_installer`). The temporary folder is always removed.
pub async fn download_eac_setup(
    client: &UpdateClient,
    settings: &UpdaterSettings,
    destination: &Path,
    temp_root: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<PathBuf, UpdateError> {
    let check = client.fetch_manifest().await?;
    // The whole package lands in the temporary folder (the setup entry itself is small).
    diskspace::ensure(
        &SystemFreeSpace,
        &[(temp_root.to_path_buf(), check.manifest.size)],
    )?;
    let staging = temp_root.join(format!("GeneralsOnline-EAC-{}", fsutil::unique_token()));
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
        let temp = dir.path().join("Temp");
        let (a, b) = (new_staging(&temp), new_staging(&temp));
        assert_ne!(a, b);
        assert_eq!(a.parent(), Some(temp.as_path()));
        assert!(
            a.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("genonline-")
        );
        fs::create_dir_all(a.join("payload")).unwrap();
        fs::create_dir_all(temp.join("other")).unwrap();
        fs::write(temp.join("genonline-file"), "f").unwrap();
        fs::write(dir.path().join("keep.txt"), "k").unwrap();
        cleanup_stale(&temp);
        assert!(!a.exists());
        assert!(temp.join("other").exists() && temp.join("genonline-file").exists());
        // Only a staging folder of this launcher is ever deleted.
        delete_staging(&temp, &temp.join("other"));
        assert!(temp.join("other").exists());
        delete_staging(&temp, dir.path());
        assert!(dir.path().join("keep.txt").exists());
    }

    #[test]
    fn the_old_updates_folder_goes_without_following_links() {
        let dir = tempfile::tempdir().unwrap();
        let (local, outside) = (dir.path().join("local"), dir.path().join("outside"));
        let updates = old_updates_dir(&local);
        fs::create_dir_all(updates.join("240117-a").join("payload")).unwrap();
        fs::write(updates.join("package-AB.zip.partial"), "p").unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("mine.txt"), "m").unwrap();
        crate::platform::junction::create(&updates.join("linked"), &outside).unwrap();
        remove_old_updates(&local);
        assert!(!updates.exists());
        assert!(outside.join("mine.txt").exists());
        // An Updates folder that is itself a link is left alone.
        crate::platform::junction::create(&updates, &outside).unwrap();
        remove_old_updates(&local);
        assert!(outside.join("mine.txt").exists());
        remove_old_updates(&dir.path().join("none"));
    }

    fn digest_fixture(root: &Path) {
        for dir in ["a", "Z", "Zz", "mid/Deep", "mid/empty", "ab", "emptydir"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for (path, body) in [
            ("B.txt", "upper b"),
            ("a.txt", "lower a"),
            ("a/b", "a slash b"),
            ("a.b", "a dot b"),
            ("Z/x", "z x"),
            ("Z.txt", "z dot txt"),
            ("ab.txt", "ab dot txt"),
            ("mid/Deep/x.bin", "deep"),
            ("mid/deep2", "deep two"),
            ("empty.txt", ""),
        ] {
            fs::write(root.join(path), body).unwrap();
        }
    }

    #[test]
    fn the_payload_digest_of_a_fixture_tree_is_pinned() {
        let dir = tempfile::tempdir().unwrap();
        digest_fixture(dir.path());
        assert_eq!(
            payload_digest(dir.path()).unwrap(),
            "43B99CD15BBCBCF9330F10B2356D15B3A06878F267AAB838345C521435642579"
        );
    }

    #[test]
    fn both_payload_walks_refuse_a_link_inside_or_at_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let (payload, outside) = (dir.path().join("payload"), dir.path().join("outside"));
        fs::create_dir_all(payload.join("sub")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        if !crate::updater::testkit::make_dir_link(&payload.join("sub").join("link"), &outside) {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        let error = payload_digest(&payload).unwrap_err();
        assert_eq!(error.to_string(), "the payload contains a link");
        let error = plan::payload_files(&payload).unwrap_err();
        assert!(
            matches!(&error, UpdateError::UnsafePath(m)
                if m.starts_with("the staged update contains a file-system link: ")),
            "{error}"
        );
        let root_link = dir.path().join("root-link");
        assert!(crate::updater::testkit::make_dir_link(&root_link, &outside));
        assert_eq!(
            payload_digest(&root_link).unwrap_err().to_string(),
            "the payload is a link"
        );
    }

    use crate::{
        testutil::{Reply, Server, zip_bytes},
        updater::{Sources, client::Timing},
    };
    use std::{ffi::OsString, io, time::Duration};
    use url::Url;

    const ZIP_ROUTE: &str = "GET /cdn/GeneralsOnline_portable_240117.zip";

    fn package() -> Vec<u8> {
        zip_bytes(&[
            ("GeneralsOnlineZH_60.exe", b"MZ new"),
            ("Data/INI/new.ini", b"ini"),
        ])
    }

    fn serve(server: &Server, zip: &[u8], version: &str) {
        server.route(
            "GET /cdn/manifest.json",
            Reply::ok(format!(
                r#"{{"version":"{version}","download_url":"https://cdn.playgenerals.online/GeneralsOnline_portable_240117.zip","size":{},"release_notes":null,"sha256":"{}"}}"#,
                zip.len(),
                fsutil::sha256_hex_upper(zip)
            )),
        );
        server.route(ZIP_ROUTE, Reply::ok(zip.to_vec()));
    }

    fn client(server: &Server, settings: &UpdaterSettings) -> UpdateClient {
        let base = Url::parse(&server.url("/cdn/")).unwrap();
        UpdateClient::new(Sources::single_base(&base, settings))
            .unwrap()
            .with_timing(Timing {
                manifest_retry: Duration::from_millis(5),
                download_retry: Duration::from_millis(5),
                probe_timeout: Duration::from_secs(2),
                ..Timing::default()
            })
    }

    fn downloads(server: &Server) -> usize {
        server
            .requests()
            .iter()
            .filter(|r| r.contains("GeneralsOnline_portable_240117.zip"))
            .count()
    }

    struct DeclinedUac;

    impl Elevator for DeclinedUac {
        fn launch(&self, _: &Path, _: &[OsString], _: &Path) -> io::Result<()> {
            Err(io::Error::from_raw_os_error(
                crate::platform::shell::ERROR_CANCELLED,
            ))
        }
    }

    /// Records the arguments instead of elevating.
    #[derive(Default)]
    struct Recording(std::sync::Mutex<Vec<OsString>>);

    impl Elevator for Recording {
        fn launch(&self, _: &Path, args: &[OsString], _: &Path) -> io::Result<()> {
            *self.0.lock().unwrap() = args.to_vec();
            Ok(())
        }
    }

    #[test]
    fn the_helper_never_starts_without_a_game_folder() {
        let dir = tempfile::tempdir().unwrap();
        let prepared = Prepared {
            staging: dir.path().join("Updates").join("staging"),
            helper: dir.path().join("helper").join("genonline_launcher.exe"),
            identity: "100126_QFE6".into(),
        };
        let (docs, exe) = (dir.path().join("docs"), dir.path().join("launcher.exe"));
        let elevator = Recording::default();
        let error = start_update_helper(
            &prepared,
            &launch(Path::new(""), &docs, &exe),
            &elevator,
            &dir.path().join("Updates"),
        )
        .unwrap_err();
        assert!(matches!(error, UpdateError::NoGameFolder), "{error:?}");
        assert!(elevator.0.lock().unwrap().is_empty(), "the helper started");
    }

    fn launch<'a>(game: &'a Path, docs: &'a Path, exe: &'a Path) -> UpdateHelper<'a> {
        UpdateHelper {
            target: game,
            documents: docs,
            install_eac: false,
            install_eos: false,
            play_after: true,
            runtime: None,
            restart_executable: exe,
            parent_pid: 7,
            data_dir: None,
            set_aside_journal: false,
        }
    }

    #[tokio::test]
    async fn a_declined_prompt_keeps_the_verified_download_and_retry_reuses_it() {
        let server = Server::start().await;
        let zip = package();
        serve(&server, &zip, "1.0.240117");
        let dir = tempfile::tempdir().unwrap();
        let updates = dir.path().join("Temp");
        let exe = dir.path().join("genonline_launcher.exe");
        fs::write(&exe, b"launcher v1").unwrap();
        let (game, docs) = (dir.path().join("game"), dir.path().join("docs"));
        let settings = UpdaterSettings::load_validated().unwrap();
        let client = client(&server, &settings);
        let check = client.fetch_manifest().await.unwrap();
        let prepared = prepare_or_reuse(
            &client,
            &check,
            &settings,
            &updates,
            &exe,
            None,
            None,
            &|_| {},
            &Cancel::new(),
        )
        .await
        .unwrap();
        assert_eq!(downloads(&server), 1);
        let error = start_update_helper(
            &prepared,
            &launch(&game, &docs, &exe),
            &DeclinedUac,
            &updates,
        )
        .unwrap_err();
        assert!(matches!(error, UpdateError::UacCancelled));
        // Kept: Retry verifies it again instead of downloading it again.
        assert!(prepared.staging.join("payload").is_dir());
        fs::write(&exe, b"launcher v1 again").unwrap();
        let phases = std::sync::Mutex::new(Vec::new());
        let again = prepare_or_reuse(
            &client,
            &check,
            &settings,
            &updates,
            &exe,
            Some(&prepared.staging),
            None,
            &|p| phases.lock().unwrap().push(p),
            &Cancel::new(),
        )
        .await
        .unwrap();
        assert_eq!(again, prepared);
        assert_eq!(downloads(&server), 1);
        assert_eq!(*phases.lock().unwrap(), [Progress::Verifying]);
        // The helper copy is the current launcher again.
        assert_eq!(fs::read(&again.helper).unwrap(), b"launcher v1 again");
        // A repair asks the helper to set an unusable journal aside. Nothing else changes.
        let recording = Recording::default();
        let mut repair = launch(&game, &docs, &exe);
        repair.set_aside_journal = true;
        start_update_helper(&again, &repair, &recording, &updates).unwrap();
        let args = recording.0.lock().unwrap().clone();
        let at = args
            .iter()
            .position(|a| a == "--set-aside-journal")
            .unwrap();
        assert_eq!(args[at + 1], "True");
        let command = helper::parse(&args).unwrap();
        assert!(matches!(
            command,
            helper::HelperCommand::Apply {
                set_aside_journal: true,
                play_after: true,
                ..
            }
        ));
        // The next start's clean-up still removes it.
        cleanup_stale(&updates);
        assert!(!prepared.staging.exists());
    }

    #[tokio::test]
    async fn a_kept_download_is_reused_only_for_the_same_verified_release() {
        let server = Server::start().await;
        let zip = package();
        serve(&server, &zip, "1.0.240117");
        let dir = tempfile::tempdir().unwrap();
        let updates = dir.path().join("Temp");
        let exe = dir.path().join("genonline_launcher.exe");
        fs::write(&exe, b"launcher").unwrap();
        let settings = UpdaterSettings::load_validated().unwrap();
        let client = client(&server, &settings);
        let check = client.fetch_manifest().await.unwrap();
        let cancel = Cancel::new();
        let first = || {
            prepare_or_reuse(
                &client,
                &check,
                &settings,
                &updates,
                &exe,
                None,
                None,
                &|_| {},
                &cancel,
            )
        };
        // A changed payload file: verified again, refused, deleted, downloaded again.
        let tampered = first().await.unwrap();
        fs::write(tampered.staging.join("payload/Data/INI/new.ini"), b"evil").unwrap();
        let fresh = prepare_or_reuse(
            &client,
            &check,
            &settings,
            &updates,
            &exe,
            Some(&tampered.staging),
            None,
            &|_| {},
            &Cancel::new(),
        )
        .await
        .unwrap();
        assert_ne!(fresh.staging, tampered.staging);
        assert!(!tampered.staging.exists());
        assert_eq!(downloads(&server), 2);
        // An added file is a change too.
        fs::write(fresh.staging.join("payload/extra.dll"), b"x").unwrap();
        assert!(reuse(&updates, &fresh.staging, &check, &settings, &exe).is_none());
        assert!(!fresh.staging.exists());
        // Another release (the manifest moved on): never reused.
        let older = first().await.unwrap();
        let mut newer = check.clone();
        newer.manifest.sha256 = "0".repeat(64);
        assert!(reuse(&updates, &older.staging, &newer, &settings, &exe).is_none());
        assert!(!older.staging.exists());
        // A folder outside the updates folder is neither used nor touched.
        let outside = dir.path().join("elsewhere");
        fs::create_dir_all(outside.join("payload")).unwrap();
        assert!(reuse(&updates, &outside, &check, &settings, &exe).is_none());
        assert!(outside.join("payload").is_dir());
        // Without its record (a staging from an older launcher): not reused.
        let unrecorded = first().await.unwrap();
        fs::remove_file(unrecorded.staging.join(STAGED_RECORD)).unwrap();
        assert!(reuse(&updates, &unrecorded.staging, &check, &settings, &exe).is_none());
    }

    #[tokio::test]
    async fn the_existing_helper_start_still_deletes_the_staging_when_declined() {
        let server = Server::start().await;
        let zip = package();
        serve(&server, &zip, "1.0.240117");
        let dir = tempfile::tempdir().unwrap();
        let updates = dir.path().join("Temp");
        let exe = dir.path().join("genonline_launcher.exe");
        fs::write(&exe, b"launcher").unwrap();
        let settings = UpdaterSettings::load_validated().unwrap();
        let client = client(&server, &settings);
        let check = client.fetch_manifest().await.unwrap();
        let prepared = prepare(
            &client,
            &check,
            &settings,
            &updates,
            &exe,
            &|_| {},
            &Cancel::new(),
        )
        .await
        .unwrap();
        let (game, docs) = (dir.path().join("game"), dir.path().join("docs"));
        let error = start_helper(
            &prepared,
            &game,
            &docs,
            false,
            false,
            &exe,
            1,
            None,
            &DeclinedUac,
            &updates,
        )
        .unwrap_err();
        assert!(matches!(error, UpdateError::UacCancelled));
        assert!(!prepared.staging.exists());
    }

    #[tokio::test]
    async fn too_little_free_space_stops_before_any_download() {
        use crate::updater::diskspace::tests::FakeSpace;
        let server = Server::start().await;
        let zip = package();
        serve(&server, &zip, "1.0.240117");
        let dir = tempfile::tempdir().unwrap();
        // Two "volumes" told apart by path prefix: the staging one and the game one.
        let staging_volume = dir.path().join("local");
        let game_volume = dir.path().join("games");
        let updates = staging_volume.join("Updates");
        let game = game_volume.join("ZH");
        let exe = dir.path().join("genonline_launcher.exe");
        fs::write(&exe, b"launcher").unwrap();
        let settings = UpdaterSettings::load_validated().unwrap();
        let client = client(&server, &settings);
        let check = client.fetch_manifest().await.unwrap();
        let size = zip.len() as u64;
        let leak =
            |p: &Path| -> &'static str { Box::leak(p.display().to_string().into_boxed_str()) };
        let (local, games) = (leak(&staging_volume), leak(&game_volume));
        let attempt = |space: FakeSpace| {
            let (client, check, settings, updates, exe, game) =
                (&client, &check, &settings, &updates, &exe, &game);
            async move {
                prepare_or_reuse(
                    client,
                    check,
                    settings,
                    updates,
                    exe,
                    None,
                    Some(&SpaceCheck {
                        probe: &space,
                        game_dir: game,
                    }),
                    &|_| {},
                    &Cancel::new(),
                )
                .await
            }
        };
        // The staging volume needs the package and its payload.
        let error = attempt(FakeSpace([(local, 2 * size - 1), (games, size)].into()))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, UpdateError::NotEnoughSpace { needed, .. } if *needed == 2 * size),
            "{error:?}"
        );
        // The game volume needs the payload.
        let error = attempt(FakeSpace([(local, 2 * size), (games, size - 1)].into()))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, UpdateError::NotEnoughSpace { volume, needed, free }
                if *needed == size && *free == size - 1 && volume.ends_with("games")),
            "{error:?}"
        );
        assert_eq!(downloads(&server), 0);
        assert!(!updates.exists());
        let prepared = attempt(FakeSpace([(local, 2 * size), (games, size)].into()))
            .await
            .unwrap();
        assert_eq!(downloads(&server), 1);
        assert!(prepared.staging.join("payload").is_dir());
    }

    #[tokio::test]
    async fn a_failed_attempt_keeps_its_partial_download_for_the_next_one() {
        let server = Server::start().await;
        let zip = package();
        serve(&server, &zip, "1.0.240117");
        // The package is not there yet.
        server.route(ZIP_ROUTE, Reply::status(503));
        let dir = tempfile::tempdir().unwrap();
        let updates = dir.path().join("Temp");
        let exe = dir.path().join("genonline_launcher.exe");
        fs::write(&exe, b"launcher").unwrap();
        let settings = UpdaterSettings::load_validated().unwrap();
        let client = client(&server, &settings);
        let check = client.fetch_manifest().await.unwrap();
        let partial = partial_download(&updates, &check.manifest);
        // Another release's leftovers are removed, ours is kept.
        fs::create_dir_all(&updates).unwrap();
        let other = updates.join("genonline-package-0123456789ABCDEF.zip.partial");
        fs::write(&other, b"old").unwrap();
        fs::write(
            updates.join("genonline-package-0123456789ABCDEF.zip.partial.json"),
            b"{}",
        )
        .unwrap();
        let cancel = Cancel::new();
        let prepare_once = || prepare(&client, &check, &settings, &updates, &exe, &|_| {}, &cancel);
        prepare_once().await.unwrap_err();
        assert!(!other.exists());
        assert!(
            !updates
                .join("genonline-package-0123456789ABCDEF.zip.partial.json")
                .exists()
        );
        // The failed attempt's staging folder is gone, and only the record of this release is left.
        let names: Vec<_> = fs::read_dir(&updates)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(names[0].ends_with(".zip.partial.json"));
        // The package is back: prepared, and the partial download is used up.
        server.route(ZIP_ROUTE, Reply::ok(zip.clone()));
        let prepared = prepare_once().await.unwrap();
        assert!(prepared.staging.join("payload").is_dir());
        assert!(!partial.exists());
    }
}
