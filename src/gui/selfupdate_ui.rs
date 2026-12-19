//! Launcher self-update glue (`selfupdate`).
//! All blocking work runs on the tokio blocking pool, and results return through
//! `slint::spawn_local`.

use super::{shared::State, tasks::record_running_tasks, update::dispatch};
use crate::App;
use genonline_launcher::{
    game::{launch, paths::AppPaths},
    launcher::main_page::Event,
    platform::{
        log,
        profile::{self, Profile},
    },
    settings::config::UpdaterSettings,
    updater::{
        Progress,
        selfupdate::{
            self, AREA, FailureKind, Release, SelfUpdateClient, SelfUpdateConfig, SelfUpdateError,
            Version,
        },
    },
};
use slint::ComponentHandle;
use std::sync::Arc;

/// Sandbox only: the release manifest URL, which may be plain http and is honoured only together
/// with `--data-dir`, so a normal installation cannot be pointed elsewhere.
const SOURCE_OVERRIDE: &str = "GENONLINE_LAUNCHER_SELF_UPDATE_URL";

pub struct SelfUpdateState {
    /// `None` while launcher updates are switched off in the build configuration, or the launcher
    /// releases carry no launcher for this system.
    client: Option<Arc<SelfUpdateClient>>,
    /// The release the last check found, for `StartLauncherUpdate`.
    release: Option<Release>,
}

impl SelfUpdateState {
    pub fn new(paths: &AppPaths, settings: &UpdaterSettings) -> Self {
        let Some(platform) = profile::Active::LAUNCHER_RELEASE else {
            log::info(
                AREA,
                "The launcher releases carry no launcher for this system; launcher updates are off",
            );
            return Self {
                client: None,
                release: None,
            };
        };
        let sandbox = paths
            .override_root()
            .and_then(|_| std::env::var(SOURCE_OVERRIDE).ok());
        if let Some(url) = &sandbox {
            log::warning(
                AREA,
                &format!("Sandbox launcher release source in use: {url}"),
            );
        }
        let config =
            SelfUpdateConfig::new(&settings.launcher_updates, sandbox.as_deref(), platform);
        let client = match config {
            Some(config) if config.enabled => Some(Arc::new(SelfUpdateClient::new(config))),
            Some(_) => {
                log::info(AREA, "Launcher updates are switched off in this build");
                None
            }
            None => {
                log::warning(
                    AREA,
                    "Invalid launcher release source; launcher updates are off",
                );
                None
            }
        };
        Self {
            client,
            release: None,
        }
    }
}

/// Reports the previous run's replacing copy result, and it must run right after `Event::Entered`.
pub fn report_last_result(ui: &App, state: &State) {
    let paths = state.borrow().paths.clone();
    let Some(result) = selfupdate::take_last_result(&paths) else {
        return;
    };
    let Some(version) = Version::parse(&result.version) else {
        log::warning(
            AREA,
            "Ignoring a launcher update result without a valid version",
        );
        return;
    };
    if result.ok {
        log::info(AREA, &format!("Launcher updated to {}", version.short()));
        return;
    }
    // This launcher is already that version or newer, so the old failure no longer matters.
    if version <= selfupdate::running_version() {
        log::info(
            AREA,
            &format!("Ignoring an old failed update to {}", version.short()),
        );
        return;
    }
    let message = result.message.unwrap_or_default();
    log::warning(
        AREA,
        &format!(
            "The launcher update to {} failed: {message}",
            version.short()
        ),
    );
    dispatch(ui, state, Event::LastLauncherUpdateFailed { version });
}

/// Runs `Effect::CheckLauncher` off the UI thread, and a build without a client is up to date at once.
pub fn check(ui: &App, state: &State) {
    let (client, runtime) = {
        let s = state.borrow();
        (s.self_update.client.clone(), s.runtime.clone())
    };
    let weak = ui.as_weak();
    let state = state.clone();
    let Some(client) = client else {
        let _ = slint::spawn_local(async move {
            if let Some(ui) = weak.upgrade() {
                dispatch(&ui, &state, Event::LauncherChecked(None));
            }
        });
        return;
    };
    let task = runtime.spawn_blocking(move || client.check(selfupdate::running_version()));
    let _ = slint::spawn_local(async move {
        let outcome = task
            .await
            .unwrap_or_else(|e| Err(SelfUpdateError::Check(e.to_string())));
        let Some(ui) = weak.upgrade() else { return };
        let running = selfupdate::running_version();
        let event = match outcome {
            Ok(None) => {
                log::info(AREA, &format!("Launcher is up to date (running {running})"));
                state.borrow_mut().self_update.release = None;
                Event::LauncherChecked(None)
            }
            Ok(Some(release)) => {
                let version = release.version;
                log::info(
                    AREA,
                    &format!("Launcher update {version} required (running {running})"),
                );
                state.borrow_mut().self_update.release = Some(release);
                Event::LauncherChecked(Some(version))
            }
            Err(error) => {
                log::warning(AREA, &format!("Launcher update check failed: {error}"));
                Event::LauncherCheckFailed
            }
        };
        dispatch(&ui, &state, event);
    });
}

/// Runs `Effect::StartLauncherUpdate`, and the launcher closes after `Event::LauncherRestarting`.
pub fn start(ui: &App, state: &State, version: Version) {
    let prepared = {
        let s = state.borrow();
        let release = s
            .self_update
            .release
            .clone()
            .filter(|release| release.version == version);
        s.self_update
            .client
            .clone()
            .zip(release)
            .map(|pair| (pair, s.paths.clone(), s.table.clone(), s.runtime.clone()))
    };
    let Some(((client, release), paths, table, runtime)) = prepared else {
        log::warning(
            AREA,
            &format!("The launcher release {version} is no longer known"),
        );
        dispatch(
            ui,
            state,
            Event::LauncherUpdateFailed {
                reason: FailureKind::Other,
            },
        );
        return;
    };
    log::info(AREA, &format!("Downloading launcher update {version}"));
    let (sender, mut receiver) = tokio::sync::watch::channel(None::<Progress>);
    let task = runtime.spawn_blocking(move || -> Result<(), SelfUpdateError> {
        selfupdate::install_gate(launch::is_game_running(table.as_ref()))?;
        let progress = {
            let sender = sender.clone();
            move |received: u64, total: u64| {
                let _ = sender.send(Some(Progress::Downloading { received, total }));
            }
        };
        let running = selfupdate::running_version();
        let bytes = client.download(&release, running, &progress, || {
            let _ = sender.send(Some(Progress::Verifying));
        })?;
        log::info(AREA, "Launcher signature and version verified");
        let staged = selfupdate::stage(&paths, release.version, &bytes)?;
        selfupdate::install_gate(launch::is_game_running(table.as_ref()))?;
        selfupdate::record_attempt(&paths, release.version);
        selfupdate::start_replacing_copy(&staged, std::process::id(), paths.override_root())?;
        log::info(
            AREA,
            &format!("Started the replacing copy {}", staged.display()),
        );
        Ok(())
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        while receiver.changed().await.is_ok() {
            let progress = receiver.borrow_and_update().clone();
            let Some(ui) = weak.upgrade() else { return };
            if let Some(progress) = progress {
                dispatch(&ui, &shared, Event::LauncherProgress(progress));
            }
        }
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task
            .await
            .unwrap_or_else(|e| Err(SelfUpdateError::Io(std::io::Error::other(e.to_string()))));
        let Some(ui) = weak.upgrade() else { return };
        let event = match outcome {
            Ok(()) => {
                record_running_tasks(&state.borrow());
                log::info(AREA, "Closing the launcher for its update");
                Event::LauncherRestarting
            }
            Err(error) => {
                log::warning(AREA, &format!("Launcher update failed: {error}"));
                Event::LauncherUpdateFailed {
                    reason: error.kind(),
                }
            }
        };
        dispatch(&ui, &state, event);
    });
}
