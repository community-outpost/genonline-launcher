//! The checks for a new client release and the release feed.

use super::anticheat::spawn_eac_inspect;
use super::home::apply_home_view;
use super::launcher::{rerun_client_plugins, spawn_home_refresh};
use super::play::start_game;
use super::setup::spawn_game_install;
use super::shared::State;
use genonline_launcher::ui::*;
use genonline_launcher::{
    delivery::{self, ContentKeys, DeliveryError, HttpBucket},
    game::{layout, versions},
    launcher::{
        app_state,
        main_page::{CheckFailure, ClientNext},
    },
    platform::log,
    settings::json::Channel,
};
use slint::ComponentHandle;
use std::time::Duration;

/// The channel pointer of the new client is asked again this often while the launcher is open.
/// The content host caches it for about 15 s, so a pushed release shows within about 45 s.
pub(super) const CLIENT_RECHECK: Duration = Duration::from_secs(20);

/// Asks the test channel which release it offers for the installed new client of the game of the
/// rail, off the UI thread, and shows an Update notice when it is newer than the installed one. A
/// failed check shows nothing, the next home refresh asks again.
pub(super) fn spawn_client_update_check(ui: &App, state: &State) {
    let (game, channel, keys, bases, state_path, runtime, generation) = {
        let mut guard = state.borrow_mut();
        let s = &mut *guard;
        let Some(launcher) = s.launcher.as_ref() else {
            return;
        };
        let busy = s
            .game_install
            .as_ref()
            .is_some_and(|install| install.running);
        if busy || !launcher.can_update_client(&s.paths) {
            return;
        }
        (
            launcher.game,
            launcher.delivery_channel(),
            s.updater.delivery.content_keys.clone(),
            s.updater.delivery.base_urls.clone(),
            layout::install_state_file(&s.paths, launcher.game),
            s.runtime.clone(),
            s.client_update.start(),
        )
    };
    let task = runtime.spawn_blocking(move || {
        let keys = ContentKeys::parse(&keys)?;
        let bucket = HttpBucket::new(&bases)?;
        let latest = delivery::latest(&bucket, &keys, game, channel)?;
        let state = versions::State::read(&state_path);
        Ok::<_, DeliveryError>(
            delivery::update_available(&latest, state.get(channel)).then_some(latest),
        )
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        let Some(ui) = weak.upgrade() else { return };
        let update = match outcome {
            Ok(Ok(latest)) => Ok(latest),
            Ok(Err(error @ (DeliveryError::Unsupported(_) | DeliveryError::LauncherTooOld(_)))) => {
                log::warning("Delivery", &format!("Online play is blocked: {error}"));
                Err(CheckFailure::NewerLauncher)
            }
            Ok(Err(error)) => {
                log::warning("Delivery", &format!("The update check failed: {error}"));
                Err(CheckFailure::Failed)
            }
            Err(_) => Err(CheckFailure::Failed),
        };
        state
            .borrow_mut()
            .client_update
            .finish(generation, game, channel, update);
        apply_home_view(&ui, &state.borrow());
        after_client_check(&ui, &state);
    });
}

/// Rechecks the channel of the new client unless a check already runs: the timer, the window
/// focus and the network coming back call it.
pub(crate) fn recheck_client_update(ui: &App, state: &State) {
    let idle = {
        let s = state.borrow();
        s.launcher.is_some() && !s.client_update.checking()
    };
    if idle {
        spawn_client_update_check(ui, state);
    }
}

/// Acts on the last answer of the new-client check: installs a found update by itself when
/// "Automatically update the game" is on and nothing holds an install, and starts the game for
/// a Play click that waited, after that install.
pub(super) fn after_client_check(ui: &App, state: &State) {
    let next = {
        let mut guard = state.borrow_mut();
        let s = &mut *guard;
        let Some(launcher) = s.launcher.as_ref() else {
            return;
        };
        let (game, channel, auto_update) = (
            launcher.game,
            launcher.delivery_channel(),
            launcher.launcher.auto_update(),
        );
        // Nothing downloads while a game runs, the check after its exit installs. A release whose
        // install was cancelled waits for a click.
        let can_install = !s.page.game_running
            && s.client_move.is_none()
            && s.game_install.is_none()
            && launcher.can_update_client(&s.paths)
            && s.client_update
                .get(game, channel)
                .is_some_and(|latest| s.auto_skip.as_ref() != Some(&latest.release));
        s.client_update
            .next(game, channel, auto_update, can_install)
    };
    match next {
        ClientNext::Nothing => {}
        ClientNext::Launch => start_game(ui, state),
        ClientNext::Install { then_play } => {
            log::info("Delivery", "Installing the update by itself");
            state.borrow_mut().play_after_install = then_play;
            spawn_game_install(ui, state);
        }
    }
}

/// Asks the content hosts at start and after each game exit or install which games have a live
/// pointer. A game with one runs the new client on the live channel as it does on test, and a
/// game without one stays on the legacy client. The answer is kept in `live-feed.json`, so an
/// offline start decides as the last one did.
pub(super) fn spawn_feed_check(ui: &App, state: &State) {
    let (keys, bases, known, known_off, runtime) = {
        let s = state.borrow();
        let Some(launcher) = s.launcher.as_ref().filter(|launcher| launcher.delivery) else {
            return;
        };
        (
            s.updater.delivery.content_keys.clone(),
            s.updater.delivery.base_urls.clone(),
            launcher.new_on_live.clone(),
            launcher.test_off.clone(),
            s.runtime.clone(),
        )
    };
    let task = runtime.spawn_blocking(move || {
        let keys = ContentKeys::parse(&keys).ok()?;
        let bucket = HttpBucket::new(&bases).ok()?;
        let all = [app_state::Game::ZeroHour, app_state::Game::Generals];
        let games: Vec<_> = all
            .into_iter()
            .filter(|game| delivery::resolve_live(&bucket, &keys, *game, known.contains(game)))
            .collect();
        let test_off: Vec<_> = all
            .into_iter()
            .filter(|game| {
                let known = !known_off.contains(game);
                !delivery::resolve_pointer(&bucket, &keys, *game, Channel::Test, known)
            })
            .collect();
        Some((games, test_off))
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok(Some((games, test_off))) = task.await else {
            return;
        };
        let Some(ui) = weak.upgrade() else { return };
        let paths = {
            let mut s = state.borrow_mut();
            let paths = s.paths.clone();
            let Some(launcher) = s.launcher.as_mut() else {
                return;
            };
            if launcher.new_on_live == games && launcher.test_off == test_off {
                return;
            }
            launcher.new_on_live.clone_from(&games);
            launcher.test_off.clone_from(&test_off);
            paths
        };
        for (path, list) in [
            (layout::live_feed_file(&paths), &games),
            (layout::test_off_file(&paths), &test_off),
        ] {
            if let Err(error) = delivery::write_live_games(&path, list) {
                log::warning(
                    "Delivery",
                    &format!("Could not write the feed state: {error}"),
                );
            }
        }
        apply_home_view(&ui, &state.borrow());
        rerun_client_plugins(&ui, &state, true);
        spawn_home_refresh(&ui, &state);
        spawn_eac_inspect(&ui, &state);
    });
}
