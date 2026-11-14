//! Launcher self-update glue (`selfupdate`, LAUNCHER_LIFECYCLE §6): the effects of the home's
//! required launcher update. `Effect::CheckLauncher` reads the release manifest,
//! `Effect::StartLauncherUpdate` downloads, verifies and stages the new launcher and starts its
//! replacing copy; the results go back to the reducer (`main_page`) as events, which decides what
//! is blocked. All blocking work runs on the tokio blocking pool; results return through
//! `slint::spawn_local`.

use crate::{App, Shared, State, dispatch, set_text};
use generals_online_prototype::{
    config::UpdaterSettings,
    log,
    main_page::{Event, LauncherStage, LauncherUpdate},
    paths::AppPaths,
    process,
    selfupdate::{
        self, AREA, Notice, Release, SelfUpdateClient, SelfUpdateConfig, SelfUpdateError, Version,
    },
    text,
    updater::Progress,
};
use slint::ComponentHandle;
use std::{path::PathBuf, sync::Arc};

/// Sandbox only: read the launcher release manifest from this URL (plain http allowed). Honoured
/// only together with `--data-dir`, so a normal installation can never be pointed elsewhere; it
/// also enables the self-update for that session.
const SOURCE_OVERRIDE: &str = "GO_LAUNCHER_SELF_UPDATE_URL";

pub struct SelfUpdateState {
    /// `None` while launcher updates are switched off in the build configuration.
    client: Option<Arc<SelfUpdateClient>>,
    /// The release the last check found, for `StartLauncherUpdate`.
    release: Option<Release>,
}

impl SelfUpdateState {
    pub fn new(paths: &AppPaths, settings: &UpdaterSettings) -> Self {
        let sandbox = paths
            .override_root()
            .and_then(|_| std::env::var(SOURCE_OVERRIDE).ok());
        if let Some(url) = &sandbox {
            log::warning(
                AREA,
                &format!("Sandbox launcher release source in use: {url}"),
            );
        }
        let config = SelfUpdateConfig::new(&settings.launcher_updates, sandbox.as_deref());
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

/// The hero notice for the launcher update state of the page.
fn notice(launcher: &LauncherUpdate) -> Notice {
    match launcher {
        LauncherUpdate::Required(version) => Notice::Available(*version),
        LauncherUpdate::Updating {
            version,
            stage: LauncherStage::Downloading { received, total },
        } => Notice::Downloading {
            version: *version,
            percent: u32::try_from((received.saturating_mul(100) / (*total).max(1)).min(100))
                .unwrap_or(100),
        },
        LauncherUpdate::Updating {
            version,
            stage: LauncherStage::Verifying,
        } => Notice::Verifying(*version),
        LauncherUpdate::Updating {
            version,
            stage: LauncherStage::Restarting,
        } => Notice::Starting(*version),
        LauncherUpdate::Failed { version, .. } => Notice::Failed(*version),
        LauncherUpdate::Idle
        | LauncherUpdate::Checking
        | LauncherUpdate::UpToDate
        | LauncherUpdate::Unavailable => Notice::None,
    }
}

/// Maps the launcher update state onto the hero notice. A click (an offer or a retry) is the
/// same as the primary button's "Update launcher" / "Retry launcher update".
pub fn apply(ui: &App, shared: &Shared) {
    let notice = notice(&shared.page.launcher);
    ui.set_launcher_update_text(set_text(text::launcher_update_notice(
        &notice,
        shared.session.language,
    )));
    ui.set_launcher_update_enabled(notice.clickable() && !shared.page.game_running);
}

/// The previous run's replacing copy left a result: a success is only logged, a failure is shown
/// (and its version is not retried automatically). Call right after `Event::Entered`.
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
    // This launcher is already that version or newer (installed some other way): nothing failed
    // that still matters.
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
    dispatch(
        ui,
        state,
        Event::LastLauncherUpdateFailed { version, message },
    );
}

/// `Effect::CheckLauncher`: reads the release manifest off the UI thread. Without a client (the
/// build switched launcher updates off) the launcher is up to date at once.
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

/// `Effect::StartLauncherUpdate`: download the signed launcher exe, verify it, stage it in
/// `Updates\launcher-<version>\` and start its replacing copy; then the reducer closes this
/// launcher (`Event::LauncherRestarting`).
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
        dispatch(
            ui,
            state,
            Event::LauncherUpdateFailed {
                message: "The launcher release is no longer known; check again.".into(),
            },
        );
        return;
    };
    log::info(AREA, &format!("Downloading launcher update {version}"));
    let (sender, mut receiver) = tokio::sync::watch::channel(None::<Progress>);
    let task = runtime.spawn_blocking(move || -> Result<PathBuf, SelfUpdateError> {
        // The replacing copy closes and replaces the launcher: never while the game runs.
        selfupdate::install_gate(process::is_game_running(table.as_ref()))?;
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
        selfupdate::install_gate(process::is_game_running(table.as_ref()))?;
        selfupdate::record_attempt(&paths, release.version);
        selfupdate::start_replacing_copy(&staged, std::process::id(), paths.override_root())?;
        log::info(
            AREA,
            &format!("Started the replacing copy {}", staged.display()),
        );
        Ok(staged)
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
            Ok(_) => {
                log::info(AREA, "Closing the launcher for its update");
                Event::LauncherRestarting
            }
            Err(error) => {
                log::warning(AREA, &format!("Launcher update failed: {error}"));
                Event::LauncherUpdateFailed {
                    message: error.to_string(),
                }
            }
        };
        dispatch(&ui, &state, event);
    });
}
