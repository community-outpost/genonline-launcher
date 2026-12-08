//! The home events and their effects, and the HTTP client of the content downloads.

use super::{
    anticheat::spawn_eac_inspect,
    client_update::{recheck_client_update, spawn_feed_check},
    compat,
    home::apply_page,
    launcher::spawn_home_refresh,
    options_ui,
    play::maybe_auto_launch,
    poll::spawn_stats,
    runtime::{spawn_runtime_check, spawn_runtime_install},
    selfupdate_ui,
    setup::spawn_game_install,
    shared::State,
};
use genonline_launcher::{
    game::paths::AppPaths,
    launcher::main_page::{Effect, Event, Network},
    platform::log,
    settings::{self, config::UpdaterSettings},
    ui::*,
    updater::{self, Sources, UpdateClient},
};
use slint::{ComponentHandle, Timer};
use std::time::{Duration, Instant};

pub(super) const EXIT_FOR_HELPER_DELAY: Duration = Duration::from_millis(1200);

/// Sandbox only: serve the manifest and package from this base URL (honoured only together
/// with `--data-dir`, so a normal installation can never be pointed elsewhere).
pub(super) const UPDATE_BASE_OVERRIDE: &str = "GENONLINE_LAUNCHER_UPDATE_BASE";

pub(super) fn dispatch(ui: &App, state: &State, event: Event) {
    let (effects, back_online) = {
        let mut s = state.borrow_mut();
        let was_running = s.page.game_running;
        let was_online = s.page.network == Network::Online;
        let effects = s.page.reduce(event);
        let running = s.page.game_running;
        if running != was_running {
            // The game started (poll or launch) or ended: the 10 s warning clock restarts.
            s.open_watch.state_changed(running, Instant::now());
        }
        (effects, !was_online && s.page.network == Network::Online)
    };
    apply_page(ui, &state.borrow());
    options_ui::sync_game_state(ui, &mut state.borrow_mut());
    maybe_auto_launch(ui, state);
    if back_online {
        recheck_client_update(ui, state);
    }
    for effect in effects {
        match effect {
            Effect::FetchStats => spawn_stats(ui, state),
            Effect::RefreshHome => {
                spawn_home_refresh(ui, state);
                spawn_feed_check(ui, state);
                spawn_runtime_check(ui, state);
                spawn_eac_inspect(ui, state);
            }
            Effect::RepairClient => {
                compat::offer_all_users_repair(ui, state, false);
                spawn_game_install(ui, state);
            }
            Effect::CancelUpdate => {
                if let Some(cancel) = &state.borrow().update_cancel {
                    cancel.cancel();
                }
            }
            Effect::ExitForHelper => exit_for_helper(),
            Effect::StartRuntimeInstall(action) => spawn_runtime_install(ui, state, action),
            Effect::CheckLauncher => selfupdate_ui::check(ui, state),
            Effect::StartLauncherUpdate(version) => selfupdate_ui::start(ui, state, version),
            Effect::ScheduleRestartTick => {
                let (weak, state) = (ui.as_weak(), state.clone());
                Timer::single_shot(Duration::from_secs(1), move || {
                    if let Some(ui) = weak.upgrade() {
                        dispatch(&ui, &state, Event::LauncherRestartTick);
                    }
                });
            }
        }
    }
}

/// The helper waits for this process to exit (`--parent-pid`), so close shortly after it
/// started, once "Installing update" was drawn.
pub(super) fn exit_for_helper() {
    log::info(updater::AREA, "Closing the launcher for the update helper");
    Timer::single_shot(EXIT_FOR_HELPER_DELAY, || {
        let _ = slint::quit_event_loop();
    });
}

pub(crate) fn create_update_client(
    paths: &AppPaths,
    settings: &UpdaterSettings,
) -> Option<UpdateClient> {
    let sources = match (
        paths.override_root(),
        std::env::var(UPDATE_BASE_OVERRIDE).ok(),
    ) {
        (Some(_), Some(base)) => match url::Url::parse(&base) {
            Ok(url) => {
                log::warning(
                    updater::AREA,
                    &format!("Sandbox update source in use: {url}"),
                );
                Sources::single_base(&url, settings)
            }
            Err(error) => {
                log::warning(
                    updater::AREA,
                    &format!("Ignoring the invalid sandbox update source: {error}"),
                );
                Sources::from_settings(settings)
            }
        },
        _ => Sources::from_settings(settings),
    };
    match UpdateClient::new(sources) {
        Ok(client) => Some(client),
        Err(error) => {
            log::error(updater::AREA, "Could not create the HTTP client", &error);
            None
        }
    }
}

/// EOS P2P in effect (Easy Anti-Cheat chosen, or on in client.json): updates install its plugin.
pub(super) fn eos_p2p_on(paths: &AppPaths) -> bool {
    let client = paths.client_json();
    settings::client::eos_p2p_effective(
        &settings::client::read_client_anticheat(&client),
        settings::client::read_eos_p2p(&client),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn updates_install_the_eos_plugin_while_eos_p2p_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        // No files: EOS P2P defaults to on.
        assert!(eos_p2p_on(&paths));
        // Turned off in client.json, with the built-in anti-cheat: off.
        write(paths.client_json(), r#"{"plugins":[]}"#);
        assert!(!eos_p2p_on(&paths));
        // Easy Anti-Cheat forces it on whatever the transport says.
        write(
            paths.client_json(),
            r#"{"plugins":[{"name":"genonline_eos","anticheat":true}]}"#,
        );
        assert!(eos_p2p_on(&paths));
        // An unreadable client.json counts as the default, which is on.
        write(paths.client_json(), "{not json");
        assert!(eos_p2p_on(&paths));
    }
}
