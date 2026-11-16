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
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

/// `<staging>\staged.json`: what a prepared staging folder holds, so a kept one (a declined
/// UAC prompt, audit H2) can be verified again before it is reused.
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
    fn walk(
        root: &Path,
        dir: &Path,
        out: &mut Vec<(String, Option<String>)>,
    ) -> std::io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if fsutil::is_reparse_point(&path)? {
                return Err(std::io::Error::other("the payload contains a link"));
            }
            let relative = path
                .strip_prefix(root)
                .map_err(std::io::Error::other)?
                .to_string_lossy()
                .replace('\\', "/");
            if fs::symlink_metadata(&path)?.is_dir() {
                out.push((relative, None));
                walk(root, &path, out)?;
            } else {
                out.push((relative, Some(fsutil::sha256_file_hex_upper(&path)?)));
            }
        }
        Ok(())
    }
    if fsutil::is_reparse_point(payload)? {
        return Err(std::io::Error::other("the payload is a link"));
    }
    let mut entries = Vec::new();
    walk(payload, payload, &mut entries)?;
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

/// A kept staging folder for this release, verified again: strictly inside `updates_root` with
/// no link on it, its record names this release (identity, package SHA-256 and size) and the
/// payload's digest matches the record. The helper copy is refreshed from `current_exe`.
/// Anything else is deleted (when it is inside the updates folder) and `None` is returned.
pub fn reuse(
    updates_root: &Path,
    staging: &Path,
    check: &ManifestCheck,
    settings: &UpdaterSettings,
    current_exe: &Path,
) -> Option<Prepared> {
    if !fsutil::is_strictly_within(updates_root, staging) {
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
        delete_staging(updates_root, staging);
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
            delete_staging(updates_root, staging);
            None
        }
    }
}

/// [`prepare`], unless `kept` (the staging of an attempt whose UAC prompt was declined) is the
/// same release and verifies again ([`reuse`]): then nothing is downloaded.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_or_reuse(
    client: &UpdateClient,
    check: &ManifestCheck,
    settings: &UpdaterSettings,
    updates_root: &Path,
    current_exe: &Path,
    kept: Option<&Path>,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<Prepared, UpdateError> {
    if let Some(kept) = kept {
        progress(Progress::Verifying);
        let (root, staging, check_copy, settings_copy, exe) = (
            updates_root.to_path_buf(),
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
            log::info(AREA, "Reusing the verified update download");
            return Ok(prepared);
        }
    }
    prepare(
        client,
        check,
        settings,
        updates_root,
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

/// Removes staging folders left by earlier updates. A folder whose helper is still running cannot
/// be deleted and is skipped.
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
        delete_staging(updates_root, &staging);
    }
    result
}

/// Copies `current_exe` to `<staging>\helper\GenOnlineLauncher.exe`.
fn copy_helper(staging: &Path, current_exe: &Path) -> Result<PathBuf, UpdateError> {
    let helper_dir = staging.join("helper");
    fs::create_dir_all(&helper_dir)?;
    let helper = helper_dir.join(HELPER_EXE);
    fs::copy(current_exe, &helper)?;
    Ok(helper)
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
        let helper = copy_helper(&staging, current_exe)?;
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
/// the staging folder unless `keep_staging` (a game update keeps its verified download for the
/// retry; the start-up clean-up removes it otherwise).
fn launch_helper(
    prepared: &Prepared,
    args: &[OsString],
    elevator: &dyn Elevator,
    updates_root: &Path,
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
                delete_staging(updates_root, &prepared.staging);
            }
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
    launch_helper(prepared, &args, elevator, updates_root, false)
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
    launch_helper(prepared, &args, elevator, updates_root, false)
}

/// How the launcher starts the elevated helper for a game update or repair.
#[derive(Clone, Copy, Debug)]
pub struct UpdateHelper<'a> {
    pub target: &'a Path,
    pub documents: &'a Path,
    pub install_eac: bool,
    /// EOS P2P on: the EOS plugin is installed even when its folder is missing.
    pub install_eos: bool,
    /// "Update and play".
    pub play_after: bool,
    /// The verified runtime staged with the update.
    pub runtime: Option<RuntimeAction>,
    pub restart_executable: &'a Path,
    pub parent_pid: u32,
    pub data_dir: Option<&'a Path>,
    /// A repair: the helper sets an unusable journal aside (`--set-aside-journal`).
    pub set_aside_journal: bool,
}

/// The launcher's helper start for a game update or repair: like [`start_helper_with_runtime`],
/// but a declined prompt or a failed start keeps the verified staging folder, so Retry reuses
/// it ([`prepare_or_reuse`]) instead of downloading again (audit H2). Blocks while the UAC
/// prompt is open, so call it off the UI thread.
pub fn start_update_helper(
    prepared: &Prepared,
    launch: &UpdateHelper<'_>,
    elevator: &dyn Elevator,
    updates_root: &Path,
) -> Result<(), UpdateError> {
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
    launch_helper(prepared, &args, elevator, updates_root, true)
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
            Err(io::Error::from_raw_os_error(crate::eac::ERROR_CANCELLED))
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
        let updates = dir.path().join("Updates");
        let exe = dir.path().join("GenOnlineLauncher.exe");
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
        // A repair asks the helper to set an unusable journal aside; nothing else changes.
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
        let updates = dir.path().join("Updates");
        let exe = dir.path().join("GenOnlineLauncher.exe");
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
        let updates = dir.path().join("Updates");
        let exe = dir.path().join("GenOnlineLauncher.exe");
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
}
