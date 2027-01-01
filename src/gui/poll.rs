//! The background polls of the game process, the settings files and the online stats.

use super::{home::apply_home_view, play, prefs_ui, shared::State, update::dispatch};
use genonline_launcher::game::detect::Game;
use genonline_launcher::{
    anticheat::eaclog,
    game::launch,
    launcher::{
        main_page::{Event, Network},
        reconcile,
    },
    platform::log,
    text,
    ui::*,
};
use slint::ComponentHandle;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// Runs one stats request in the background (the network probe) and feeds the result back.
pub(super) fn spawn_stats(ui: &App, state: &State) {
    let (client, runtime) = {
        let s = state.borrow();
        (s.channel_stats(), s.runtime.clone())
    };
    let Some(client) = client else {
        dispatch(ui, state, Event::StatsFailed);
        return;
    };
    let handle = runtime.spawn(async move { client.get_stats(false).await });
    let (weak, state) = (ui.as_weak(), state.clone());
    let spawned = slint::spawn_local(async move {
        let result = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        let event = match result {
            Ok(Ok(result)) => Event::StatsSucceeded {
                stats: result.stats,
                protocol_label: result.protocol_label(),
                latency_ms: result.latency_ms,
            },
            Ok(Err(error)) => {
                // Logged when the state changes, not on every 10 s retry.
                if state.borrow().page.network != Network::Unavailable {
                    log::warning("Network", &format!("Stats unavailable: {error}"));
                }
                Event::StatsFailed
            }
            Err(error) => {
                log::warning("Network", &format!("Stats task failed: {error}"));
                Event::StatsFailed
            }
        };
        dispatch(&ui, &state, event);
    });
    if let Err(error) = spawned {
        log::warning("Network", &format!("Could not wait for the stats: {error}"));
    }
}

pub(super) const SETTINGS_POLL: Duration = Duration::from_secs(2);

/// Runs the settings reconciliation (`settings::reconcile`), unless the state is in use (a
/// window event that arrives inside a borrow) or a game runs, because a game rewrites its
/// Options.ini when it exits. An open Options page without unsaved edits then shows the files.
pub(crate) fn reconcile_now(ui: &App, state: &State, trigger: reconcile::Trigger) {
    {
        let Ok(s) = state.try_borrow() else {
            return;
        };
        if s.page.game_running || launch::any_game_running(s.table.as_ref()) {
            return;
        }
        reconcile::reconcile_now(&s.paths, trigger);
    }
    prefs_ui::reload_if_clean(ui, state);
}

/// One process poll runs on a blocking worker, and at most one runs at a time.
pub(super) fn spawn_process_poll(ui: &App, state: &State) {
    let (monitor, table, runtime, flag, page_game) = {
        let s = state.borrow();
        (
            s.monitor.clone(),
            s.table.clone(),
            s.runtime.clone(),
            s.poll_in_flight.clone(),
            s.launcher.as_ref().map(|launcher| launcher.game),
        )
    };
    if flag.swap(true, Ordering::SeqCst) {
        return;
    }
    // While a launch starts, the Easy Anti-Cheat log gives the line under the button.
    // The page shows its own game, and a client of the other game only names it.
    let handle = runtime.spawn_blocking(move || {
        let table = launch::Snapshot::new(table.as_ref());
        let (game, page) = monitor.poll_for_in(&table, page_game);
        let other = page_game
            .map(|game| match game {
                Game::ZeroHour => Game::Generals,
                Game::Generals => Game::ZeroHour,
            })
            .filter(|other| launch::is_running_for(&table, *other));
        let log = match game {
            launch::GameState::Starting { since } => {
                eaclog::root().and_then(|root| eaclog::read_since(&root, since))
            }
            _ => None,
        };
        let retail = launch::running_retail(&table, launch::running_images);
        let exit = monitor.early_exit();
        let relaunch = monitor.take_relaunch_request();
        (game, page, other, log, retail, exit, relaunch)
    });
    let (weak, shared, release) = (ui.as_weak(), state.clone(), flag.clone());
    let spawned = slint::spawn_local(async move {
        let result = handle.await;
        release.store(false, Ordering::SeqCst);
        if let (Some(ui), Ok((game, page, other, log, retail, exit, relaunch))) =
            (weak.upgrade(), result)
        {
            let was_running = ui.get_game_running();
            let running = game.running();
            note_start(&shared, game, log, exit);
            if shared.borrow().other_running != other {
                shared.borrow_mut().other_running = other;
                apply_home_view(&ui, &shared.borrow());
            }
            if shared.borrow().page.retail != retail {
                dispatch(&ui, &shared, Event::RetailRunning(retail));
            }
            dispatch(&ui, &shared, Event::GameRunning(page.running()));
            if was_running && !ui.get_game_running() {
                reconcile_now(&ui, &shared, reconcile::Trigger::GameEnded);
            }
            if relaunch {
                relaunch_game(&ui, &shared);
            }
            warn_if_open_state_persists(&shared, running);
        }
    });
    if spawned.is_err() {
        flag.store(false, Ordering::SeqCst);
    }
}

/// Starts the game again after it asked for that by its exit code, through the path Update and
/// play and `--play` take: it waits for the running checks and starts only when the home offers
/// Play. A request while a game runs or soon after the last relaunch, which would be a loop, is
/// refused.
fn relaunch_game(ui: &App, state: &State) {
    let decision = state
        .borrow_mut()
        .relaunch_guard
        .decide(ui.get_game_running(), Instant::now());
    match decision {
        launch::RelaunchDecision::GameRunning => log::warning(
            "Game",
            "The game asked to be started again, but a game still runs",
        ),
        launch::RelaunchDecision::TooSoon => log::warning(
            "Game",
            &format!(
                "The game asked to be started again within {} s of the last relaunch, so it is not started",
                launch::RELAUNCH_MIN_INTERVAL.as_secs()
            ),
        ),
        launch::RelaunchDecision::Start => {
            log::info("Game", "Starting the game again on its request");
            state.borrow_mut().auto_launch = true;
            play::maybe_auto_launch(ui, state);
        }
    }
}

/// Keeps the Starting state of the home: since when and the bootstrapper's last step. A result
/// other than "loaded" becomes the home's launch failure (the red line with Repair), and so does
/// a start that ended before any game window showed.
pub(super) fn note_start(
    state: &State,
    game: launch::GameState,
    log: Option<eaclog::Progress>,
    exit: Option<i32>,
) {
    let mut s = state.borrow_mut();
    if !game.running() {
        s.stop_asked = None;
        if s.starting.is_some() && s.home_error.is_none() {
            log::warning(
                "Game",
                &format!("The game closed before its window opened (exit code {exit:?})"),
            );
            s.home_error = Some(text::HomeError::closed_while_starting(
                exit,
                s.session.language,
            ));
        }
    }
    let launch::GameState::Starting { since } = game else {
        s.starting = None;
        return;
    };
    if let Some((code, text)) = log.as_ref().and_then(eaclog::Progress::failure) {
        let error = text::HomeError::anticheat(code, text);
        if s.home_error.as_ref() != Some(&error) {
            log::warning(
                "Game",
                &format!("Easy Anti-Cheat ended the start: {}", error.body),
            );
            s.home_error = Some(error);
        }
    }
    let known = s
        .starting
        .as_ref()
        .and_then(|(_, progress)| progress.clone());
    s.starting = Some((since, log.or(known)));
}

/// After the game-running state lasted 10 s, one warning with the process list (read on a
/// blocking worker).
pub(super) fn warn_if_open_state_persists(state: &State, running: bool) {
    let (due, table, runtime) = {
        let mut s = state.borrow_mut();
        (
            s.open_watch.tick(running, Instant::now()),
            s.table.clone(),
            s.runtime.clone(),
        )
    };
    if due {
        runtime.spawn_blocking(move || {
            log::warning(
                "Game",
                &launch::open_state_warning(&launch::describe_running_processes(table.as_ref())),
            );
        });
    }
}
