//! Launcher self-update glue (`selfupdate`): the release check that runs with the normal update
//! check, the notice in the hero and the click that downloads, verifies and starts Setup. All
//! blocking updater work runs on the tokio blocking pool; results return through
//! `slint::spawn_local`.

use crate::{App, Shared, State, set_text};
use generals_online_prototype::{
    config::UpdaterSettings,
    log,
    paths::AppPaths,
    process,
    selfupdate::{
        self, AREA, Decision, Notice, Release, SelfUpdateClient, SelfUpdateConfig, SelfUpdateError,
    },
    text,
};
use slint::{ComponentHandle, Timer};
use std::{path::PathBuf, sync::Arc, time::Duration};

/// Sandbox only: read the launcher release manifest from this URL (plain http allowed). Honoured
/// only together with `--data-dir`, so a normal installation can never be pointed elsewhere; it
/// also enables the self-update for that session.
const SOURCE_OVERRIDE: &str = "GO_LAUNCHER_SELF_UPDATE_URL";
/// How long "Restarting to update the launcher…" stays on screen before the launcher exits.
const EXIT_DELAY: Duration = Duration::from_millis(1200);

pub struct SelfUpdateState {
    /// `None` while launcher updates are disabled (the shipped default).
    client: Option<Arc<SelfUpdateClient>>,
    release: Option<Release>,
    notice: Notice,
    checking: bool,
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
                log::info(AREA, "Launcher updates are disabled");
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
            notice: Notice::None,
            checking: false,
        }
    }
}

/// Maps the notice onto the hero. A click is possible only for an offer (or a retry), while the
/// game is not running and no game update is being installed.
pub fn apply(ui: &App, shared: &Shared) {
    let update = &shared.self_update;
    ui.set_launcher_update_text(set_text(text::launcher_update_notice(
        &update.notice,
        shared.session.language,
    )));
    ui.set_launcher_update_enabled(update.notice.clickable() && shared.page.options_enabled());
}

/// Fetches the release manifest off the UI thread and offers a newer launcher. Skipped while a
/// check or an install is running, and when updates are disabled.
pub fn check(ui: &App, state: &State) {
    let (client, runtime) = {
        let mut s = state.borrow_mut();
        let update = &mut s.self_update;
        let idle = matches!(
            update.notice,
            Notice::None | Notice::Available(_) | Notice::Failed(_)
        );
        let Some(client) = update.client.clone().filter(|_| idle && !update.checking) else {
            return;
        };
        update.checking = true;
        (client, s.runtime.clone())
    };
    let task = {
        let client = client.clone();
        runtime.spawn_blocking(move || client.check(selfupdate::running_version()))
    };
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task
            .await
            .unwrap_or_else(|e| Err(SelfUpdateError::Check(e.to_string())));
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = state.borrow_mut();
            let update = &mut s.self_update;
            update.checking = false;
            let running = selfupdate::running_version();
            match outcome {
                Ok(None) => {
                    log::info(AREA, &format!("Launcher is up to date (running {running})"));
                    update.notice = Notice::None;
                    update.release = None;
                }
                Ok(Some(release)) => {
                    match selfupdate::decide(client.config().enabled, running, release.version) {
                        Decision::Offer(version) => {
                            if update.notice.version() != Some(version) {
                                log::info(
                                    AREA,
                                    &format!(
                                        "Launcher update {version} available (running {running})"
                                    ),
                                );
                                update.notice = Notice::Available(version);
                            }
                            update.release = Some(release);
                        }
                        Decision::UpToDate | Decision::Disabled => {
                            log::info(
                                AREA,
                                &format!(
                                    "Launcher is up to date (running {running}, latest {})",
                                    release.version
                                ),
                            );
                            update.notice = Notice::None;
                            update.release = None;
                        }
                    }
                }
                Err(error) => {
                    log::warning(AREA, &format!("Launcher update check failed: {error}"));
                }
            }
        }
        apply(&ui, &state.borrow());
    });
}

/// The notice was clicked: download Setup, verify its signature, make sure the game is not
/// running, show "Restarting…" for a moment, then start Setup passively with a relaunch (the
/// updater exits the process).
pub fn install(ui: &App, state: &State) {
    let (client, release, table, data_dir, runtime) = {
        let mut s = state.borrow_mut();
        let allowed = s.self_update.notice.clickable() && s.page.options_enabled();
        let (Some(client), Some(release)) =
            (s.self_update.client.clone(), s.self_update.release.clone())
        else {
            return;
        };
        if !allowed {
            return;
        }
        s.self_update.notice = Notice::Downloading {
            version: release.version,
            percent: 0,
        };
        (
            client,
            release,
            s.table.clone(),
            s.paths.override_root().map(PathBuf::from),
            s.runtime.clone(),
        )
    };
    apply(ui, &state.borrow());
    let version = release.version;
    log::info(AREA, &format!("Downloading launcher update {version}"));
    let (sender, mut receiver) = tokio::sync::watch::channel(None::<Notice>);
    let task = {
        let (client, release, table) = (client.clone(), release.clone(), table.clone());
        runtime.spawn_blocking(move || {
            selfupdate::install_gate(process::is_game_running(table.as_ref()))?;
            let progress = {
                let sender = sender.clone();
                move |received: u64, total: u64| {
                    let percent = (received.saturating_mul(100) / total.max(1)).min(100) as u32;
                    let notice = Notice::Downloading { version, percent };
                    sender.send_if_modified(|current| {
                        let changed = current.as_ref() != Some(&notice);
                        *current = Some(notice);
                        changed
                    });
                }
            };
            // The crate verifies the minisign signature right after the download.
            let bytes =
                client.download(&release, selfupdate::running_version(), &progress, || {
                    let _ = sender.send(Some(Notice::Verifying(version)));
                })?;
            log::info(AREA, "Launcher setup signature verified");
            // Setup closes and replaces the launcher: never while the game runs.
            selfupdate::install_gate(process::is_game_running(table.as_ref()))?;
            Ok::<_, SelfUpdateError>(bytes)
        })
    };
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        while receiver.changed().await.is_ok() {
            let notice = *receiver.borrow_and_update();
            let Some(ui) = weak.upgrade() else { return };
            let Some(notice) = notice else { continue };
            {
                let mut s = shared.borrow_mut();
                // Late progress never overwrites the final state.
                if !matches!(
                    s.self_update.notice,
                    Notice::Downloading { .. } | Notice::Verifying(_)
                ) {
                    continue;
                }
                s.self_update.notice = notice;
            }
            apply(&ui, &shared.borrow());
        }
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task
            .await
            .unwrap_or_else(|e| Err(SelfUpdateError::Io(std::io::Error::other(e.to_string()))));
        let Some(ui) = weak.upgrade() else { return };
        match outcome {
            Ok(bytes) => {
                log::info(AREA, "Closing the launcher for its setup");
                state.borrow_mut().self_update.notice = Notice::Starting(version);
                apply(&ui, &state.borrow());
                Timer::single_shot(EXIT_DELAY, move || {
                    // Starts Setup and exits the process; it returns only on failure.
                    let (weak, state) = (weak, state);
                    let task = runtime.spawn_blocking(move || {
                        selfupdate::install_gate(process::is_game_running(table.as_ref()))?;
                        log::info(AREA, &format!("Starting launcher setup {version}"));
                        client.install(&release, bytes, data_dir.as_deref())
                    });
                    let _ = slint::spawn_local(async move {
                        let outcome = task.await.unwrap_or_else(|e| {
                            Err(SelfUpdateError::Io(std::io::Error::other(e.to_string())))
                        });
                        if let Err(error) = outcome {
                            log::warning(AREA, &format!("Launcher update failed: {error}"));
                            state.borrow_mut().self_update.notice = Notice::Failed(version);
                            if let Some(ui) = weak.upgrade() {
                                apply(&ui, &state.borrow());
                            }
                        }
                    });
                });
            }
            Err(error) => {
                log::warning(AREA, &format!("Launcher update failed: {error}"));
                state.borrow_mut().self_update.notice = Notice::Failed(version);
                apply(&ui, &state.borrow());
            }
        }
    });
}
