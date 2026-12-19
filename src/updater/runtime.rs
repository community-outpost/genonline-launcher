//! Installing the Visual C++ runtime for the game.
//!
//! The launcher side downloads the pinned redistributable into the update staging area
//! (`<staging>\runtime\VC_redist.x86.exe`) and checks size, SHA-256 and SHA-512 against the pin
//! in `config/updater.settings.json`, and an existing file is never reused. The elevated helper
//! (`helper`) runs it through `install_staged`, which verifies it again right before executing
//! it: the staging folder is user-writable, so a file that was swapped after the download must
//! not run elevated. The check opens the file so that nobody can write to or replace it while
//! it is hashed and while the installer runs from it.

use super::{AREA, Cancel, Progress, UpdateError, partial_path};
use crate::{
    platform::{
        fsutil, log,
        vcruntime::{RuntimeAction, RuntimeOutcome, RuntimeReport},
    },
    settings::config::GameRuntime,
};
use reqwest::{Client, header, redirect};
use sha2::{Digest, Sha256, Sha512};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

/// The staging sub-folder that holds the redistributable.
pub const RUNTIME_DIR: &str = "runtime";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(600);
const RETRY_DELAY: Duration = Duration::from_millis(500);
const CHUNK_HINT: usize = 128 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimePackage {
    pub url: Url,
    pub file_name: String,
    pub size: u64,
    pub sha256: String,
    pub sha512: String,
}

impl RuntimePackage {
    /// The configured pin. Plain HTTP is refused here as well as by the configuration check.
    pub fn from_settings(runtime: &GameRuntime) -> Result<Self, UpdateError> {
        Self::with_url(runtime, &runtime.url, true)
    }

    fn with_url(runtime: &GameRuntime, url: &str, https_only: bool) -> Result<Self, UpdateError> {
        let url = Url::parse(url)
            .map_err(|e| UpdateError::InvalidManifest(format!("runtime URL: {e}")))?;
        if https_only && url.scheme() != "https" {
            return Err(UpdateError::InvalidManifest(
                "The runtime download must use HTTPS".into(),
            ));
        }
        Ok(Self {
            url,
            file_name: runtime.file_name.clone(),
            size: runtime.size,
            sha256: runtime.sha256.clone(),
            sha512: runtime.sha512.clone(),
        })
    }

    /// Tests serve the file from a local server over plain HTTP.
    #[cfg(test)]
    pub fn for_test(runtime: &GameRuntime, url: &str) -> Self {
        Self::with_url(runtime, url, false).unwrap()
    }
}

pub fn staged_path(staging: &Path, file_name: &str) -> PathBuf {
    staging.join(RUNTIME_DIR).join(file_name)
}

/// Uses the update client's transport settings and follows redirects only to HTTPS.
pub fn http_client() -> Result<Client, reqwest::Error> {
    crate::platform::tls::ensure_provider();
    Client::builder()
        .no_proxy()
        .timeout(TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_nodelay(true)
        .user_agent(super::client::USER_AGENT)
        .default_headers({
            let mut headers = header::HeaderMap::new();
            headers.insert(header::ACCEPT, header::HeaderValue::from_static("*/*"));
            headers
        })
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.url().scheme() == "https" && attempt.previous().len() < 5 {
                attempt.follow()
            } else {
                attempt.error("The runtime download redirected to a non-HTTPS address")
            }
        }))
        .build()
}

/// Streams `reader` through both hashes and compares the length and the digests with the pin.
pub fn verify_reader(package: &RuntimePackage, reader: &mut impl Read) -> Result<(), UpdateError> {
    let (mut sha256, mut sha512) = (Sha256::new(), Sha512::new());
    let mut buffer = vec![0u8; CHUNK_HINT];
    let mut length: u64 = 0;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        length += read as u64;
        if length > package.size {
            break;
        }
        sha256.update(&buffer[..read]);
        sha512.update(&buffer[..read]);
    }
    if length != package.size {
        return Err(UpdateError::Verification(
            "The runtime installer size does not match the pinned size".into(),
        ));
    }
    if !fsutil::hex_upper(&sha256.finalize()).eq_ignore_ascii_case(&package.sha256) {
        return Err(UpdateError::Verification(
            "The runtime installer failed SHA-256 verification".into(),
        ));
    }
    if !fsutil::hex_upper(&sha512.finalize()).eq_ignore_ascii_case(&package.sha512) {
        return Err(UpdateError::Verification(
            "The runtime installer failed SHA-512 verification".into(),
        ));
    }
    Ok(())
}

/// Downloads the redistributable through `<destination>.partial` in two attempts, renaming it only after the size and both hashes match, and never reuses an earlier file.
pub async fn download(
    http: &Client,
    package: &RuntimePackage,
    destination: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<(), UpdateError> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let partial = partial_path(destination);
    let mut last_error = String::new();
    for attempt in 0..2 {
        cancel.check()?;
        let _ = fs::remove_file(&partial);
        let _ = fs::remove_file(destination);
        log::info(
            AREA,
            &format!(
                "Downloading the runtime installer from {}",
                package.url.host_str().unwrap_or_default()
            ),
        );
        let outcome = match download_once(http, package, &partial, progress, cancel).await {
            Ok(()) => {
                progress(Progress::Verifying);
                let (expected, file) = (package.clone(), partial.clone());
                tokio::task::spawn_blocking(move || {
                    verify_reader(&expected, &mut File::open(&file)?)
                })
                .await
                .map_err(|e| UpdateError::Io(io::Error::other(e)))
                .and_then(|verified| verified)
                .and_then(|()| fs::rename(&partial, destination).map_err(UpdateError::Io))
            }
            Err(error) => Err(error),
        };
        match outcome {
            Ok(()) => {
                log::info(AREA, "Runtime installer size and hashes verified");
                return Ok(());
            }
            Err(UpdateError::Cancelled) => {
                let _ = fs::remove_file(&partial);
                return Err(UpdateError::Cancelled);
            }
            Err(error) => {
                log::warning(AREA, &format!("Runtime download failed: {error}"));
                last_error = error.to_string();
                if attempt == 0 {
                    tokio::select! {
                        () = cancel.cancelled() => {}
                        () = tokio::time::sleep(RETRY_DELAY) => {}
                    }
                }
            }
        }
    }
    let _ = fs::remove_file(&partial);
    cancel.check()?;
    Err(UpdateError::Download(last_error))
}

async fn download_once(
    http: &Client,
    package: &RuntimePackage,
    partial: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<(), UpdateError> {
    let size = package.size;
    progress(Progress::Downloading {
        received: 0,
        total: size,
    });
    let request = http.get(package.url.clone()).send();
    let mut response = tokio::select! {
        () = cancel.cancelled() => return Err(UpdateError::Cancelled),
        response = request => response.map_err(|e| UpdateError::Download(e.to_string()))?,
    };
    if !response.status().is_success() {
        return Err(UpdateError::Download(format!("HTTP {}", response.status())));
    }
    if let Some(length) = response.content_length()
        && length != size
    {
        return Err(UpdateError::Verification(
            "The runtime source reported a size that does not match the pin".into(),
        ));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(partial)?;
    let mut received: u64 = 0;
    let mut buffer = Vec::with_capacity(CHUNK_HINT);
    loop {
        let chunk = tokio::select! {
            () = cancel.cancelled() => return Err(UpdateError::Cancelled),
            chunk = response.chunk() => chunk.map_err(|e| UpdateError::Download(e.to_string()))?,
        };
        let Some(chunk) = chunk else { break };
        received += chunk.len() as u64;
        if received > size {
            return Err(UpdateError::Verification(
                "The downloaded runtime installer exceeded the pinned size".into(),
            ));
        }
        buffer.extend_from_slice(&chunk);
        if buffer.len() >= CHUNK_HINT {
            file.write_all(&buffer)?;
            buffer.clear();
        }
        progress(Progress::Downloading {
            received,
            total: size,
        });
    }
    file.write_all(&buffer)?;
    file.sync_all()?;
    Ok(())
}

/// Downloads and verifies the redistributable into `<staging>\runtime\`, removing that folder again on failure.
pub async fn stage(
    http: &Client,
    package: &RuntimePackage,
    staging: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
    cancel: &Cancel,
) -> Result<PathBuf, UpdateError> {
    let destination = staged_path(staging, &package.file_name);
    let result = download(http, package, &destination, progress, cancel).await;
    if result.is_err() {
        let _ = fs::remove_dir_all(staging.join(RUNTIME_DIR));
    }
    result.map(|()| destination)
}

/// Runs the redistributable as a plain process start, because the helper is already elevated.
pub trait RuntimeRunner: Send + Sync {
    fn run(&self, installer: &Path, args: &[&str], working_dir: &Path) -> io::Result<i32>;
}

/// The real redistributable. Never constructed by tests.
pub struct SystemRuntimeRunner;

impl RuntimeRunner for SystemRuntimeRunner {
    fn run(&self, installer: &Path, args: &[&str], working_dir: &Path) -> io::Result<i32> {
        let status = std::process::Command::new(installer)
            .args(args)
            .current_dir(working_dir)
            .status()?;
        Ok(status.code().unwrap_or(-1))
    }
}

/// The location checks of the staged installer: no link on the staging path, the runtime
/// folder or the file, and the file lies below the staging folder.
fn validate_location(staging: &Path, installer: &Path) -> Result<(), UpdateError> {
    let unsafe_path = |detail: &str| UpdateError::UnsafePath(detail.to_owned());
    if !fsutil::is_strictly_within(staging, installer) {
        return Err(unsafe_path(
            "The runtime installer is outside the staging folder",
        ));
    }
    if fsutil::has_reparse_ancestor(staging).unwrap_or(true) {
        return Err(unsafe_path(
            "The update staging folder must not pass through file-system links",
        ));
    }
    for path in [staging.join(RUNTIME_DIR), installer.to_path_buf()] {
        if fsutil::is_reparse_point(&path).unwrap_or(true) {
            return Err(unsafe_path(
                "The staged runtime installer is missing or is a file-system link",
            ));
        }
    }
    Ok(())
}

/// Verifies the staged installer against the pin and runs it, reporting every outcome as a [`RuntimeReport`] instead of returning an error.
pub fn install_staged(
    staging: &Path,
    runtime: &GameRuntime,
    action: RuntimeAction,
    runner: &dyn RuntimeRunner,
) -> RuntimeReport {
    let package = match RuntimePackage::from_settings(runtime) {
        Ok(package) => package,
        Err(error) => return RuntimeReport::not_run(error.to_string()),
    };
    run_installer(
        staging,
        &staged_path(staging, &package.file_name),
        action,
        runner,
        |locked| {
            locked.seek(SeekFrom::Start(0))?;
            verify_reader(&package, locked)
        },
    )
}

/// The setup that follows a repair that failed because it found nothing to repair.
fn fallback(action: RuntimeAction) -> Option<RuntimeAction> {
    (action == RuntimeAction::Repair).then_some(RuntimeAction::Install)
}

/// Opens the staged `installer` locked, runs `check` on it and starts it. A repair that fails is followed by an install, unless another setup is running.
fn run_installer(
    staging: &Path,
    installer: &Path,
    action: RuntimeAction,
    runner: &dyn RuntimeRunner,
    check: impl FnOnce(&mut File) -> Result<(), UpdateError>,
) -> RuntimeReport {
    let installer = installer.to_path_buf();
    if let Err(error) = validate_location(staging, &installer) {
        log::warning(AREA, &format!("Runtime installer refused: {error}"));
        return RuntimeReport::not_run(error.to_string());
    }
    // The handle stays open until the installer has finished: nothing can replace the verified
    // bytes in between.
    let mut locked = match fsutil::open_locked(&installer) {
        Ok(file) => file,
        Err(error) => {
            return RuntimeReport::not_run(format!(
                "The runtime installer could not be opened: {error}"
            ));
        }
    };
    if let Err(error) = check(&mut locked) {
        log::warning(AREA, &format!("Runtime installer refused: {error}"));
        return RuntimeReport::not_run(error.to_string());
    }
    let working_dir = installer.parent().unwrap_or(staging);
    let mut report = run_once(&installer, action, working_dir, runner);
    if let (Some(next), RuntimeOutcome::Failed(code)) = (fallback(action), report.outcome)
        && !report.did_not_run()
        && code != crate::platform::vcruntime::ANOTHER_INSTALL_RUNNING
    {
        log::info(
            AREA,
            "The repair failed, so the runtime is installed instead",
        );
        report = run_once(&installer, next, working_dir, runner);
    }
    drop(locked);
    report
}

fn run_once(
    installer: &Path,
    action: RuntimeAction,
    working_dir: &Path,
    runner: &dyn RuntimeRunner,
) -> RuntimeReport {
    log::info(
        AREA,
        &format!("Running the runtime installer ({})", action.as_str()),
    );
    match runner.run(installer, &action.arguments(), working_dir) {
        Ok(code) => {
            log::info(AREA, &format!("The runtime installer exited with {code}"));
            RuntimeReport::from_outcome(RuntimeOutcome::from_exit_code(code))
        }
        Err(error) => {
            log::error(AREA, "The runtime installer could not be started", &error);
            RuntimeReport::not_run(format!(
                "The runtime installer could not be started: {error}"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        settings::config::UpdaterSettings,
        testutil::{Reply, Server},
        updater::testkit::fake_runtime_pin as runtime_for,
    };
    use std::sync::Mutex;

    const CONTENT: &[u8] = b"fake redistributable bytes";

    async fn serve(body: Vec<u8>) -> (Server, RuntimePackage) {
        let server = Server::start().await;
        server.route("GET /VC_redist.x86.exe", Reply::ok(body));
        let package =
            RuntimePackage::for_test(&runtime_for(CONTENT), &server.url("/VC_redist.x86.exe"));
        (server, package)
    }

    #[tokio::test]
    async fn a_good_download_is_verified_and_staged() {
        let (server, package) = serve(CONTENT.to_vec()).await;
        let staging = tempfile::tempdir().unwrap();
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let probe = seen.clone();
        let path = stage(
            &http_client().unwrap(),
            &package,
            staging.path(),
            &move |p| {
                if let Progress::Downloading { received, .. } = p {
                    probe.store(received, std::sync::atomic::Ordering::SeqCst);
                }
            },
            &Cancel::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            path,
            staging.path().join("runtime").join("VC_redist.x86.exe")
        );
        assert_eq!(fs::read(&path).unwrap(), CONTENT);
        assert_eq!(
            seen.load(std::sync::atomic::Ordering::SeqCst),
            CONTENT.len() as u64
        );
        assert!(!partial_path(&path).exists());
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_wrong_hash_is_rejected_and_nothing_is_left_behind() {
        // Same length, different bytes.
        let (server, package) = serve(b"FAKE REDISTRIBUTABLE BYTES".to_vec()).await;
        let staging = tempfile::tempdir().unwrap();
        let error = stage(
            &http_client().unwrap(),
            &package,
            staging.path(),
            &|_| {},
            &Cancel::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, UpdateError::Download(_)), "{error}");
        assert!(error.to_string().contains("SHA-256"), "{error}");
        assert!(!staging.path().join("runtime").exists());
        // Two attempts, both rejected.
        assert_eq!(server.requests().len(), 2);
    }

    #[tokio::test]
    async fn an_oversized_body_is_rejected() {
        let mut body = CONTENT.to_vec();
        body.extend_from_slice(b" and more");
        let (_server, package) = serve(body).await;
        let staging = tempfile::tempdir().unwrap();
        let error = stage(
            &http_client().unwrap(),
            &package,
            staging.path(),
            &|_| {},
            &Cancel::new(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, UpdateError::Download(_)), "{error}");
        assert!(!staging.path().join("runtime").exists());
    }

    #[tokio::test]
    async fn a_short_body_and_an_http_error_are_rejected() {
        let (_server, package) = serve(CONTENT[..5].to_vec()).await;
        let staging = tempfile::tempdir().unwrap();
        assert!(
            stage(
                &http_client().unwrap(),
                &package,
                staging.path(),
                &|_| {},
                &Cancel::new()
            )
            .await
            .is_err()
        );
        let server = Server::start().await;
        server.route("GET /VC_redist.x86.exe", Reply::status(404));
        let package =
            RuntimePackage::for_test(&runtime_for(CONTENT), &server.url("/VC_redist.x86.exe"));
        assert!(
            stage(
                &http_client().unwrap(),
                &package,
                staging.path(),
                &|_| {},
                &Cancel::new()
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn an_existing_file_is_never_reused() {
        let staging = tempfile::tempdir().unwrap();
        let target = staged_path(staging.path(), "VC_redist.x86.exe");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        // A leftover that would even pass verification.
        fs::write(&target, CONTENT).unwrap();
        let server = Server::start().await;
        server.route("GET /VC_redist.x86.exe", Reply::status(500));
        let package =
            RuntimePackage::for_test(&runtime_for(CONTENT), &server.url("/VC_redist.x86.exe"));
        assert!(
            stage(
                &http_client().unwrap(),
                &package,
                staging.path(),
                &|_| {},
                &Cancel::new()
            )
            .await
            .is_err()
        );
        assert!(!target.exists());
    }

    #[test]
    fn plain_http_is_refused_for_the_configured_pin() {
        let mut runtime = runtime_for(CONTENT);
        runtime.url = "http://download.example/VC_redist.x86.exe".into();
        assert!(RuntimePackage::from_settings(&runtime).is_err());
    }

    #[test]
    fn the_embedded_pin_is_https() {
        let package =
            RuntimePackage::from_settings(&UpdaterSettings::load().unwrap().game_runtime).unwrap();
        assert_eq!(package.url.scheme(), "https");
    }

    type DuringRun = Box<dyn Fn(&Path) + Send + Sync>;

    /// Records the call and answers with a scripted exit code.
    struct Fake {
        code: io::Result<i32>,
        calls: Mutex<Vec<(PathBuf, Vec<String>)>>,
        /// Runs while the "installer" runs (tamper attempts).
        during: Option<DuringRun>,
    }

    impl Fake {
        fn exits(code: i32) -> Self {
            Self {
                code: Ok(code),
                calls: Mutex::default(),
                during: None,
            }
        }
    }

    impl RuntimeRunner for Fake {
        fn run(&self, installer: &Path, args: &[&str], _working_dir: &Path) -> io::Result<i32> {
            self.calls.lock().unwrap().push((
                installer.to_path_buf(),
                args.iter().map(|a| (*a).to_owned()).collect(),
            ));
            if let Some(during) = &self.during {
                during(installer);
            }
            match &self.code {
                Ok(code) => Ok(*code),
                Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
            }
        }
    }

    fn staged(content: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("Updates").join("runtime-1");
        let file = staged_path(&staging, "VC_redist.x86.exe");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, content).unwrap();
        (dir, staging)
    }

    #[test]
    fn a_verified_installer_runs_with_the_documented_arguments() {
        let (_dir, staging) = staged(CONTENT);
        let runner = Fake::exits(0);
        let report = install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Install,
            &runner,
        );
        assert_eq!(
            report,
            RuntimeReport::from_outcome(RuntimeOutcome::Installed)
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].0,
            staging.join("runtime").join("VC_redist.x86.exe")
        );
        assert_eq!(calls[0].1, ["/install", "/quiet", "/norestart"]);
        drop(calls);
        let repair = Fake::exits(0);
        install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Repair,
            &repair,
        );
        assert_eq!(
            repair.calls.lock().unwrap()[0].1,
            ["/repair", "/quiet", "/norestart"]
        );
    }

    #[test]
    fn exit_codes_become_reports() {
        let (_dir, staging) = staged(CONTENT);
        let runtime = runtime_for(CONTENT);
        let run = |code| {
            install_staged(
                &staging,
                &runtime,
                RuntimeAction::Install,
                &Fake::exits(code),
            )
            .outcome
        };
        assert_eq!(run(1638), RuntimeOutcome::Installed);
        assert_eq!(run(3010), RuntimeOutcome::RestartRequired);
        assert_eq!(run(1641), RuntimeOutcome::RestartRequired);
        assert_eq!(run(1602), RuntimeOutcome::Cancelled);
        assert_eq!(run(1223), RuntimeOutcome::Cancelled);
        assert_eq!(run(5100), RuntimeOutcome::Failed(5100));
    }

    #[test]
    fn a_start_failure_is_reported_as_not_run() {
        let (_dir, staging) = staged(CONTENT);
        let runner = Fake {
            code: Err(io::Error::new(io::ErrorKind::PermissionDenied, "denied")),
            calls: Mutex::default(),
            during: None,
        };
        let report = install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Install,
            &runner,
        );
        assert!(report.did_not_run());
        assert!(!report.outcome.succeeded());
    }

    #[test]
    fn a_swapped_installer_is_never_executed() {
        // Same size, different bytes: the staging folder is user-writable.
        let (_dir, staging) = staged(b"FAKE REDISTRIBUTABLE BYTES");
        let runner = Fake::exits(0);
        let report = install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Install,
            &runner,
        );
        assert!(report.did_not_run());
        assert!(report.message.unwrap().contains("SHA-256"));
        assert!(runner.calls.lock().unwrap().is_empty());
        // A longer or shorter file fails the size check.
        for content in [&b"short"[..], b"fake redistributable bytes and a payload"] {
            let (_dir, staging) = staged(content);
            let runner = Fake::exits(0);
            let report = install_staged(
                &staging,
                &runtime_for(CONTENT),
                RuntimeAction::Install,
                &runner,
            );
            assert!(report.did_not_run());
            assert!(runner.calls.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn a_missing_installer_is_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("Updates").join("runtime-1");
        fs::create_dir_all(&staging).unwrap();
        let runner = Fake::exits(0);
        let report = install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Install,
            &runner,
        );
        assert!(report.did_not_run());
        assert!(runner.calls.lock().unwrap().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn nothing_can_replace_the_verified_file_while_the_installer_runs() {
        let (_dir, staging) = staged(CONTENT);
        let outcomes = std::sync::Arc::new(Mutex::new(Vec::new()));
        let record = outcomes.clone();
        let runner = Fake {
            code: Ok(0),
            calls: Mutex::default(),
            during: Some(Box::new(move |installer| {
                let mut seen = record.lock().unwrap();
                seen.push(fs::OpenOptions::new().write(true).open(installer).is_err());
                seen.push(fs::remove_file(installer).is_err());
                seen.push(fs::rename(installer, installer.with_extension("old")).is_err());
            })),
        };
        let report = install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Install,
            &runner,
        );
        assert!(report.outcome.succeeded());
        assert_eq!(*outcomes.lock().unwrap(), [true, true, true]);
        // Released afterwards.
        assert_eq!(
            fs::read(staged_path(&staging, "VC_redist.x86.exe")).unwrap(),
            CONTENT
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_link_in_the_staging_path_is_refused() {
        use std::os::windows::fs::symlink_dir;
        let (dir, staging) = staged(CONTENT);
        let moved = dir.path().join("elsewhere");
        fs::rename(staging.join("runtime"), &moved).unwrap();
        // A directory symlink needs a privilege on some machines, so skip when it cannot be made.
        if symlink_dir(&moved, staging.join("runtime")).is_err() {
            return;
        }
        let runner = Fake::exits(0);
        let report = install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Install,
            &runner,
        );
        assert!(report.did_not_run());
        assert!(runner.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn an_installer_outside_the_staging_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("VC_redist.x86.exe");
        fs::write(&outside, CONTENT).unwrap();
        let staging = dir.path().join("Updates").join("x");
        fs::create_dir_all(&staging).unwrap();
        assert!(validate_location(&staging, &outside).is_err());
    }

    /// Answers each run with the next scripted exit code.
    struct Sequence(Mutex<Vec<i32>>, Mutex<Vec<Vec<String>>>);

    impl Sequence {
        fn of(codes: &[i32]) -> Self {
            Self(
                Mutex::new(codes.iter().rev().copied().collect()),
                Mutex::default(),
            )
        }

        fn arguments(&self) -> Vec<Vec<String>> {
            self.1.lock().unwrap().clone()
        }
    }

    impl RuntimeRunner for Sequence {
        fn run(&self, _installer: &Path, args: &[&str], _working_dir: &Path) -> io::Result<i32> {
            self.1
                .lock()
                .unwrap()
                .push(args.iter().map(|a| (*a).to_owned()).collect());
            Ok(self.0.lock().unwrap().pop().unwrap())
        }
    }

    #[test]
    fn a_repair_reports_each_exit_code_of_the_installer() {
        for (code, outcome) in [
            (0, RuntimeOutcome::Installed),
            (1638, RuntimeOutcome::Installed),
            (3010, RuntimeOutcome::RestartRequired),
            (1641, RuntimeOutcome::RestartRequired),
        ] {
            let (_dir, staging) = staged(CONTENT);
            let runner = Sequence::of(&[code]);
            let report = install_staged(
                &staging,
                &runtime_for(CONTENT),
                RuntimeAction::Repair,
                &runner,
            );
            assert_eq!(report, RuntimeReport::from_outcome(outcome), "{code}");
            assert_eq!(runner.arguments(), [["/repair", "/quiet", "/norestart"]]);
        }
    }

    #[test]
    fn a_failed_repair_is_followed_by_an_install_unless_another_setup_runs() {
        let (_dir, staging) = staged(CONTENT);
        let runner = Sequence::of(&[1605, 0]);
        let report = install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Repair,
            &runner,
        );
        assert_eq!(
            report,
            RuntimeReport::from_outcome(RuntimeOutcome::Installed)
        );
        assert_eq!(
            runner.arguments(),
            [
                ["/repair", "/quiet", "/norestart"],
                ["/install", "/quiet", "/norestart"]
            ]
        );
        let busy = Sequence::of(&[1618]);
        let report = install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Repair,
            &busy,
        );
        assert_eq!(report.outcome, RuntimeOutcome::Failed(1618));
        assert_eq!(busy.arguments().len(), 1);
        let install = Sequence::of(&[1603]);
        install_staged(
            &staging,
            &runtime_for(CONTENT),
            RuntimeAction::Install,
            &install,
        );
        assert_eq!(install.arguments().len(), 1);
    }
}
