//! Starting the game and the Play button.

use super::{
    compat,
    folders::{change_folder, follow_folder_link},
    home::{apply_home_view, home_view},
    launcher::{eac_ready, launch_open},
    options_ui::{RepairAsk, ask_repair},
    setup::spawn_game_install,
    shared::{GameInstall, Shared, State},
    update::dispatch,
    workbench_ui::{catalog_error, progress_line},
};
use genonline_launcher::{
    content::catalog::{self, CatalogError},
    delivery::packs,
    game::{
        launch::{self, SystemSpawner},
        patch_pack,
        profiles::Profile,
    },
    launcher::main_page::{AutoLaunch, Event, Primary},
    platform::{log, vcruntime::RuntimeAction},
    text,
    ui::*,
    updater::Cancel,
};
use slint::{ComponentHandle, Timer};
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

/// How long a Play click waits for a running update check before the game starts without it.
pub(super) const PLAY_WAIT_BUDGET: Duration = Duration::from_secs(10);

/// "Update and play" and `--play`: once the home has finished its checks the game starts through
/// the same path as the Play button (EAC / channel / offline rules, the pending
/// restart gate). The intent is dropped as soon as the page offers anything but Play.
pub(super) fn maybe_auto_launch(ui: &App, state: &State) {
    let decision = {
        let s = state.borrow();
        if !s.auto_launch {
            return;
        }
        s.page.auto_launch()
    };
    match decision {
        AutoLaunch::Wait => {}
        AutoLaunch::Cancel => {
            state.borrow_mut().auto_launch = false;
            log::info(
                "Game",
                "Not starting the game by itself: the launcher shows something else",
            );
        }
        AutoLaunch::Launch => {
            let ask = {
                let mut s = state.borrow_mut();
                s.auto_launch = false;
                s.ask_offline && s.page.primary().0 == Primary::PlayOffline
            };
            if ask {
                log::info("Game", "--play asks before it starts the game offline");
                ui.set_offline_prompt(true);
                return;
            }
            log::info(
                "Game",
                "Starting the game by itself (Update and play or --play)",
            );
            start_game(ui, state);
        }
    }
}

/// A Play click: it waits for a running update check of the new client, for a short time budget,
/// then starts the game or the update found first (`after_client_check`).
pub(super) fn launch_game(ui: &App, shared: &State) {
    if !shared.borrow_mut().client_update.press_play() {
        start_game(ui, shared);
        return;
    }
    apply_home_view(ui, &shared.borrow());
    let (weak, state) = (ui.as_weak(), shared.clone());
    Timer::single_shot(PLAY_WAIT_BUDGET, move || {
        let Some(ui) = weak.upgrade() else { return };
        if state.borrow_mut().client_update.give_up_waiting() {
            log::info(
                "Delivery",
                "The update check did not answer in time, starting the game",
            );
            start_game(&ui, &state);
        }
    });
}

pub(super) fn start_game(ui: &App, shared: &State) {
    start_checked(ui, shared, None);
}

/// The mods Play loads: the game folder they are in and the playset.
type ModSet = (PathBuf, Profile);

/// What Play loads now. `None` while the game has no client Play could start.
fn mod_set(shared: &Shared) -> Option<ModSet> {
    let launcher = shared.launcher.as_ref()?;
    let folder = launcher.patch_pack_folder(&shared.paths)?;
    Some((folder, launcher.profiles().active_profile()))
}

/// [`start_game`] after the mods of `checked` were checked.
fn start_checked(ui: &App, shared: &State, checked: Option<&ModSet>) {
    {
        let mut s = shared.borrow_mut();
        let s = &mut *s;
        if let Some(launcher) = s.launcher.as_mut() {
            launcher.reread_options(&s.paths, &s.game_args);
        }
    }
    if !follow_folder_link(ui, shared) {
        return;
    }
    // Compatibility settings of the game exes make Easy Anti-Cheat fail to start them, and the
    // all-users ones need the elevated repair first.
    if launch_open(&shared.borrow()) && compat::offer_all_users_repair(ui, shared, true) {
        return;
    }
    if launch_open(&shared.borrow()) && fetch_live_patch(ui, shared) {
        return;
    }
    if launch_open(&shared.borrow()) && check_mods(ui, shared, checked) {
        return;
    }
    let outcome = {
        let s = shared.borrow();
        let language = s.session.language;
        let Some(launcher) = &s.launcher else { return };
        // Play waits for the anti-cheat setup, which must have exited before the game starts.
        if !launch_open(&s) {
            return;
        }
        // Offline (server unavailable) launches without Easy Anti-Cheat.
        // The community patch pack comes first so the data.include below lists it.
        if let Some(request) = launcher.community_patch_request(&s.paths, &s.updater) {
            patch_pack::install_local(&request);
        }
        if let Some(resolved) = launcher.write_client_settings(&s.paths) {
            if resolved.profile.is_modded() {
                log::info(
                    "Game",
                    &format!("Starting modded with the profile {}", resolved.profile.name),
                );
            }
            for entry in &resolved.missing {
                log::warning(
                    "Game",
                    &format!("{entry} is gone from the custom folder and is skipped"),
                );
            }
        }
        // A channel that needs a newer launcher allows only the offline start.
        let offline = s.page.offline()
            || s.client_update
                .newer_launcher(launcher.game, launcher.delivery_channel());
        let launched = launcher
            .plan_route(&s.paths, &s.game_args, offline, eac_ready(&s))
            .and_then(|plan| s.monitor.launch(&plan, &SystemSpawner, launcher.game));
        launched.map_err(|error| {
            log::error("Game", "Game launch failed", &error);
            text::HomeError::launch(&error, language)
        })
    };
    match outcome {
        Ok(()) => {
            {
                let mut s = shared.borrow_mut();
                s.home_error = None;
                s.stopped = None;
                s.starting = Some((SystemTime::now(), None));
            }
            dispatch(ui, shared, Event::GameRunning(true));
        }
        Err(error) => {
            shared.borrow_mut().home_error = Some(error);
            apply_home_view(ui, &shared.borrow());
        }
    }
}

/// Live Zero Hour starts only with the newest community patch in place, so Play fetches it
/// first and starts the game once it is there. Returns whether Play waits for it.
fn fetch_live_patch(ui: &App, state: &State) -> bool {
    let (request, delivery, cache, runtime, language, channel) = {
        let s = state.borrow();
        if s.patch_fetching {
            return true;
        }
        let Some(launcher) = &s.launcher else {
            return false;
        };
        let Some(request) = launcher.patch_request(&s.paths, &s.updater) else {
            return false;
        };
        let channel = launcher.delivery_channel();
        if patch_pack::ready(&request) {
            return false;
        }
        (
            request,
            s.updater.delivery.clone(),
            s.paths.community_patch_cache(),
            s.runtime.clone(),
            s.session.language,
            channel,
        )
    };
    log::info("Community patch", "Play installs the community patch first");
    {
        let mut s = state.borrow_mut();
        s.patch_fetching = true;
        s.home_error = Some(text::HomeError::patch_downloading(language));
    }
    apply_home_view(ui, &state.borrow());
    let task = runtime.spawn_blocking(move || {
        let (bucket, keys) = packs::configured(&delivery).map_err(|error| error.to_string())?;
        patch_pack::install_from_feed(&bucket, &keys, channel, &request, &cache, &Cancel::new())
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await.unwrap_or_else(|error| Err(error.to_string()));
        let Some(ui) = weak.upgrade() else { return };
        state.borrow_mut().patch_fetching = false;
        match outcome {
            Ok(version) => {
                log::info(
                    "Community patch",
                    &format!("The patch {version} is in place, starting the game"),
                );
                state.borrow_mut().home_error = None;
                start_game(&ui, &state);
            }
            Err(why) => {
                log::warning(
                    "Community patch",
                    &format!("Live Play did not start without the patch: {why}"),
                );
                state.borrow_mut().home_error = Some(text::HomeError::patch_failed(&why, language));
                apply_home_view(&ui, &state.borrow());
            }
        }
    });
    true
}

/// Play checks the files of the active mods, patches and add-ons and repairs them, then starts the
/// game. One that is not installed, or cannot be repaired, stops it. Returns whether Play waits or
/// stops. A game folder and playset that were just `checked` start the game; when either changed
/// meanwhile, the new ones are checked.
fn check_mods(ui: &App, state: &State, checked: Option<&ModSet>) -> bool {
    let (game, mods, runtime, language) = {
        let s = state.borrow();
        let (Some(launcher), Some(mods)) = (&s.launcher, mod_set(&s)) else {
            return false;
        };
        (launcher.game, mods, s.runtime.clone(), s.session.language)
    };
    let (folder, profile) = &mods;
    let mut items = Vec::new();
    for id in &profile.catalog {
        let Some(installed) = catalog::installed::find(folder, id) else {
            log::warning("Game", &format!("Play stopped: {id} is not installed"));
            state.borrow_mut().home_error = Some(text::HomeError::mod_missing(id, language));
            apply_home_view(ui, &state.borrow());
            return true;
        };
        items.push((id.clone(), installed.item.name));
    }
    if items.is_empty() || checked == Some(&mods) {
        return false;
    }
    log::info("Game", &format!("Play checks {:?} first", profile.catalog));
    let cancel = Cancel::new();
    let first_name = items[0].1.clone();
    let first = progress_line(&first_name, catalog::Phase::Checking, None, language);
    // How the last client install ended, which comes back after the check.
    let last_install = {
        let mut s = state.borrow_mut();
        s.home_error = None;
        s.game_install.replace(GameInstall {
            game,
            mod_check: Some(first),
            running: true,
            done: 0,
            total: 0,
            cancel: cancel.clone(),
            failure: None,
        })
    };
    apply_home_view(ui, &state.borrow());
    let (sender, mut receiver) = tokio::sync::watch::channel((String::new(), None));
    let task = {
        let (folder, cancel) = (folder.clone(), cancel.clone());
        runtime.spawn_blocking(move || {
            let started = Instant::now();
            for (id, name) in items {
                catalog::check(
                    &folder,
                    &id,
                    &mut |progress| {
                        let percent = progress.percent();
                        let line = progress_line(&name, progress.phase, percent, language);
                        let next = (line, percent);
                        if *sender.borrow() != next {
                            let _ = sender.send(next);
                        }
                    },
                    &cancel,
                )
                .map_err(|error| (name.clone(), error))?;
            }
            log::info(
                "Game",
                &format!("The mods are ready after {:.1?}", started.elapsed()),
            );
            Ok(())
        })
    };
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let playset_changed =
            || !cancel.is_cancelled() && mod_set(&state.borrow()).as_ref() != Some(&mods);
        let mut restart = false;
        // Ends with the task, which holds the sender.
        while receiver.changed().await.is_ok() {
            let (line, percent) = receiver.borrow_and_update().clone();
            let Some(ui) = weak.upgrade() else { return };
            if let Some(install) = state.borrow_mut().game_install.as_mut() {
                install.mod_check = Some(line);
                (install.done, install.total) = (percent.unwrap_or(0), 100);
            }
            apply_home_view(&ui, &state.borrow());
            if playset_changed() {
                restart = true;
                cancel.cancel();
            }
        }
        let outcome = task.await.unwrap_or_else(|error| {
            let error = CatalogError::Io(std::io::Error::other(error));
            Err((first_name, error))
        });
        let Some(ui) = weak.upgrade() else { return };
        state.borrow_mut().game_install = last_install;
        let start = match outcome {
            // The new game or playset is checked instead, when that game has a client.
            _ if restart || playset_changed() => mod_set(&state.borrow()).is_some(),
            _ if cancel.is_cancelled() => {
                log::info("Game", "The mod check was cancelled");
                false
            }
            Ok(()) => true,
            Err((name, error)) => {
                log::warning(
                    "Game",
                    &format!("Play stopped: {name} could not be repaired: {error}"),
                );
                let why = catalog_error(&error, &name, language);
                state.borrow_mut().home_error =
                    Some(text::HomeError::mod_failed(&name, &why, language));
                false
            }
        };
        apply_home_view(&ui, &state.borrow());
        if start {
            // A check that stopped early does not count, even when the change was undone since.
            start_checked(&ui, &state, (!restart).then_some(&mods));
        }
    });
    true
}

/// What a click on the home's button or line link does.
pub(super) fn home_action(ui: &App, shared: &State, action: text::HomeAction) {
    use text::HomeAction;
    match action {
        HomeAction::Primary => press_primary(ui, shared),
        HomeAction::Play => launch_game(ui, shared),
        HomeAction::Repair => dispatch(ui, shared, Event::RepairRequested),
        HomeAction::InstallAnticheat => ask_repair(ui, shared, RepairAsk::Anticheat),
        HomeAction::UpdateClient => spawn_game_install(ui, shared),
        HomeAction::Secondary => ui.invoke_secondary_action(),
        HomeAction::RetryNetwork => dispatch(ui, shared, Event::RefreshTick),
        HomeAction::Stop => {
            shared.borrow_mut().stop_asked = Some(Instant::now());
            apply_home_view(ui, &shared.borrow());
        }
        HomeAction::KeepPlaying => {
            shared.borrow_mut().stop_asked = None;
            apply_home_view(ui, &shared.borrow());
        }
        HomeAction::StopNow => {
            let (table, runtime, page_game) = {
                let mut s = shared.borrow_mut();
                s.stop_asked = None;
                s.stopped = Some(Instant::now());
                let page_game = s.launcher.as_ref().map(|launcher| launcher.game);
                (s.table.clone(), s.runtime.clone(), page_game)
            };
            apply_home_view(ui, &shared.borrow());
            // Stop ends only the game of this page. The next process polls end the session.
            runtime.spawn_blocking(move || {
                for game in table.processes().unwrap_or_default() {
                    let of_page = page_game.map_or_else(
                        || launch::is_game_process_name(&game.name),
                        |page_game| launch::is_process_of(&game.name, page_game),
                    );
                    if of_page
                        && let Err(error) = launch::terminate(game.pid, Duration::from_secs(5))
                    {
                        log::error("Game", &format!("Could not stop {}", game.name), &error);
                    }
                }
            });
        }
    }
}

/// The home's button: the action the view gives it (Play, Install game runtime, or the fix a
/// problem turned it into).
pub(super) fn press_button(ui: &App, shared: &State) {
    let view = home_view(&shared.borrow());
    if view.primary_enabled {
        home_action(ui, shared, view.action);
    }
}

/// The page's primary step (Play, Install game runtime, the launcher update, Install of a new
/// client).
pub(super) fn press_primary(ui: &App, shared: &State) {
    let install_offered = {
        let s = shared.borrow();
        let running = s.game_install.as_ref().is_some_and(|i| i.running);
        !running
            && s.launcher
                .as_ref()
                .is_some_and(|launcher| launcher.can_install_client(&s.paths))
    };
    if install_offered {
        if !shared.borrow().page.game_running {
            spawn_game_install(ui, shared);
        }
        return;
    }
    let locate = shared
        .borrow()
        .launcher
        .as_ref()
        .is_some_and(|l| l.needs_generals_folder());
    if locate {
        change_folder(ui, shared, "generals");
        return;
    }
    let (primary, enabled) = shared.borrow().page.primary();
    if !enabled {
        return;
    }
    // The anti-cheat setup holds the primary button off while it runs and after it failed.
    if !home_view(&shared.borrow()).primary_enabled {
        return;
    }
    match primary {
        Primary::Play | Primary::PlayOffline => launch_game(ui, shared),
        Primary::InstallRuntime => dispatch(
            ui,
            shared,
            Event::RuntimeInstallRequested(RuntimeAction::Install),
        ),
        Primary::Busy => {}
    }
}
