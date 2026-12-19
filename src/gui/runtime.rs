//! The Visual C++ runtime check and install.

use super::{
    shared::{Shared, State, set_text},
    update::dispatch,
};
use genonline_launcher::{
    game::launch,
    launcher::main_page::Event,
    platform::{
        log,
        vcruntime::{self, RuntimeAction, RuntimeStatus},
    },
    text,
    ui::*,
    updater::{
        self, Cancel, Progress, UpdateError,
        helper::RunasElevator,
        prepare,
        runtime::{
            RuntimePackage, {self as vcdownload},
        },
    },
};
use slint::ComponentHandle;
use std::path::PathBuf;

pub(super) fn apply_runtime(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let status = shared.runtime_status.as_ref();
    let (detail, label, tone) = text::runtime_row(
        status,
        &shared.updater.game_runtime.minimum_version,
        language,
    );
    let d = ui.global::<Diagnostics>();
    d.set_runtime_detail(set_text(detail));
    d.set_runtime_status(set_text(label));
    d.set_runtime_tone(tone.into());
    let (message, is_error) = shared.runtime_message.clone().unwrap_or_default();
    d.set_runtime_message(set_text(message));
    d.set_runtime_message_error(is_error);
}

/// Only reads the Visual C++ runtime, so nothing is installed from here.
pub(super) fn show_troubleshooting(ui: &App) {
    ui.set_options_tab(5);
    ui.set_launcher_view(1);
}

pub(super) fn spawn_runtime_check(ui: &App, state: &State) {
    let (minimum, runtime, client_dir) = {
        let s = state.borrow();
        (
            s.updater.game_runtime.minimum_version.clone(),
            s.runtime.clone(),
            s.client_dir(),
        )
    };
    let handle =
        runtime.spawn_blocking(move || vcruntime::detect_system(&minimum, client_dir.as_deref()));
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok(status) = handle.await else { return };
        let Some(ui) = weak.upgrade() else { return };
        apply_runtime_check(&ui, &state, status);
    });
}

/// Without a runtime for the client the Troubleshooting row goes away and the home keeps offering nothing.
pub(super) fn apply_runtime_check(ui: &App, state: &State, status: Option<RuntimeStatus>) {
    ui.global::<Diagnostics>()
        .set_runtime_shown(status.is_some());
    let Some(status) = status else {
        return;
    };
    apply_runtime_status(ui, state, status);
}

fn apply_runtime_status(ui: &App, state: &State, status: RuntimeStatus) {
    {
        let mut s = state.borrow_mut();
        // While the install runs, the row keeps showing what was there before.
        if !s.page.busy() {
            s.runtime_status = Some(status);
        }
    }
    dispatch(ui, state, Event::RuntimeChecked(status));
}

/// "Install game runtime" (home) or Install / Repair (Troubleshooting): downloads and verifies
/// the Microsoft redistributable into the update staging area, then asks for administrator
/// permission once for the helper that runs it. Only reachable from a user click.
pub(super) fn spawn_runtime_install(ui: &App, state: &State, action: RuntimeAction) {
    let cancel = Cancel::new();
    let (settings, temp_root, data_dir, table, runtime, client_dir) = {
        let mut s = state.borrow_mut();
        s.update_cancel = Some(cancel.clone());
        s.runtime_message = None;
        (
            s.updater.clone(),
            s.paths.temp_root(),
            s.paths.override_root().map(PathBuf::from),
            s.table.clone(),
            s.runtime.clone(),
            s.client_dir(),
        )
    };
    let (sender, mut receiver) = tokio::sync::watch::channel(None::<Progress>);
    let task = runtime.spawn(async move {
        if launch::is_game_running(table.as_ref()) {
            return Err(UpdateError::GameRunning);
        }
        let pin = settings.game_runtime.for_this_system();
        let package = RuntimePackage::from_settings(&pin)?;
        let minimum = settings.game_runtime.minimum_version.clone();
        let reading = tokio::task::spawn_blocking(move || {
            vcruntime::read_system(&minimum, client_dir.as_deref())
        })
        .await
        .map_err(|e| UpdateError::Io(std::io::Error::other(e)))?;
        let action = match vcruntime::plan_fix(action, reading.as_ref(), pin.package_version()) {
            vcruntime::RuntimeFix::Run(planned) => planned,
            vcruntime::RuntimeFix::NewerThanPackage { installed, package } => {
                return Err(UpdateError::RuntimeNewerThanPackage {
                    installed: installed.to_string(),
                    package: package.to_string(),
                });
            }
        };
        let http = vcdownload::http_client().map_err(|e| UpdateError::Download(e.to_string()))?;
        let current_exe = std::env::current_exe()?;
        let updates_root = temp_root;
        let progress = {
            let sender = sender.clone();
            move |p: Progress| {
                let _ = sender.send(Some(p));
            }
        };
        let prepared = prepare::prepare_runtime(
            &http,
            &package,
            &updates_root,
            &current_exe,
            &progress,
            &cancel,
        )
        .await?;
        if launch::is_game_running(table.as_ref()) {
            prepare::delete_staging(&updates_root, &prepared.staging);
            return Err(UpdateError::GameRunning);
        }
        progress(Progress::WaitingForPermission);
        log::info(
            updater::AREA,
            "Starting the runtime helper (administrator permission)",
        );
        tokio::task::spawn_blocking(move || {
            prepare::start_runtime_helper(
                &prepared,
                action,
                &current_exe,
                std::process::id(),
                data_dir.as_deref(),
                &RunasElevator,
                &updates_root,
            )
        })
        .await
        .map_err(|e| UpdateError::Io(std::io::Error::other(e)))?
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        while receiver.changed().await.is_ok() {
            let progress = receiver.borrow_and_update().clone();
            let Some(ui) = weak.upgrade() else { return };
            if let Some(progress) = progress {
                dispatch(&ui, &shared, Event::RuntimeProgress(progress));
            }
        }
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        let Some(ui) = weak.upgrade() else { return };
        let language = state.borrow().session.language;
        state.borrow_mut().update_cancel = None;
        let failed = |text: String| {
            (
                Event::RuntimeInstallFailed {
                    message: text.clone(),
                    cancelled: false,
                },
                Some((text, true)),
            )
        };
        let (event, message) = match outcome {
            Ok(Ok(())) => (Event::RuntimeHelperStarted, None),
            // The user cancelled the download or declined the prompt: not an error.
            Ok(Err(error @ (UpdateError::Cancelled | UpdateError::UacCancelled))) => {
                log::info(updater::AREA, &format!("Runtime installation: {error}"));
                let text = text::runtime_error_text(&error, language);
                (
                    Event::RuntimeInstallFailed {
                        message: String::new(),
                        cancelled: true,
                    },
                    Some((text, false)),
                )
            }
            Ok(Err(error)) => {
                log::warning(
                    updater::AREA,
                    &format!("Runtime installation failed: {error}"),
                );
                failed(text::runtime_error_text(&error, language))
            }
            Err(error) => {
                log::warning(
                    updater::AREA,
                    &format!("Runtime installation task failed: {error}"),
                );
                failed(text::runtime_error_text(
                    &UpdateError::Io(std::io::Error::other(error.to_string())),
                    language,
                ))
            }
        };
        if let Some(message) = message {
            state.borrow_mut().runtime_message = Some(message);
        }
        dispatch(&ui, &state, event);
    });
}
