//! Entering the launcher stage and wiring its window.

use super::{
    anticheat::{
        ClientSave, apply_eac, client_save_message, pick_anticheat, save_client_json,
        spawn_eac_inspect,
    },
    cli::parse_cli,
    client_update::{
        CLIENT_RECHECK, after_client_check, recheck_client_update, spawn_client_update_check,
        spawn_feed_check,
    },
    folders::{fill_missing_generals, save_game_folders, save_user_data_folder},
    home::{apply_home, apply_home_view, apply_page, home_view, refresh},
    options_ui,
    play::{home_action, launch_game, maybe_auto_launch, press_button},
    poll::{SETTINGS_POLL, reconcile_now, spawn_process_poll},
    prefs_ui,
    runtime::{apply_runtime_check, show_troubleshooting, spawn_runtime_check},
    selfupdate_ui,
    shared::{Shared, State},
    start_request,
    tasks::resume_tasks,
    update::{dispatch, eos_p2p_on},
};
use genonline_launcher::{
    Stage,
    anticheat::{
        self,
        eac::{EacLocations, EacStatus},
    },
    delivery,
    game::{
        detect::{self, SystemSources},
        launch, layout, legacy_cleanup, patch_pack,
        patch_watch::PatchWatcher,
        paths::AppPaths,
    },
    launcher::{
        app_state::{self, LauncherState},
        main_page::{Event, LauncherAction, MainPage, Secondary},
        reconcile,
    },
    online::patch_notes_feed,
    platform::{
        log,
        profile::{self, Profile},
        shell,
        shortcut::{self, ShortcutWriter},
        vcruntime::{self, RuntimeStatus},
    },
    settings::{self, json::Channel},
    text,
    ui::*,
};
use slint::{ComponentHandle, SharedString, Timer, TimerMode};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};

/// The `App` stage of the launcher (`refresh`).
pub(crate) const LAUNCHER_STAGE: i32 = 4;

/// Loads the website's patch notes in the current language. A failure leaves the card as it
/// is, and an answer for a language that is no longer the current one is dropped.
pub(super) fn spawn_notes_feed(ui: &App, state: &State) {
    let (feeds, language, runtime) = {
        let s = state.borrow();
        let sources = &s.updater.content_sources;
        (
            std::iter::once(&sources.patch_notes_feed_url)
                .chain(&sources.patch_notes_feed_mirrors)
                .cloned()
                .collect::<Vec<_>>(),
            s.session.language,
            s.runtime.clone(),
        )
    };
    // An empty feed URL turns the feed off, mirrors included.
    if feeds[0].is_empty() {
        return;
    }
    let urls: Vec<_> = feeds
        .iter()
        .filter_map(|feed| patch_notes_feed::feed_url(feed, language))
        .collect();
    let handle = runtime.spawn(async move {
        for url in urls {
            if let Some(notes) = patch_notes_feed::fetch_notes(url).await {
                return Some(notes);
            }
        }
        None
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let spawned = slint::spawn_local(async move {
        let Ok(Some(notes)) = handle.await else {
            return;
        };
        let Some(ui) = weak.upgrade() else { return };
        let mut s = state.borrow_mut();
        if s.session.language == language && !notes.is_empty() {
            s.feed_notes = notes;
            s.feed_language = language;
            apply_feed_note(&ui, &s);
        }
    });
    if let Err(error) = spawned {
        log::warning(
            "Launcher",
            &format!("Could not wait for the patch notes: {error}"),
        );
    }
}

/// Shows the newest note of the client or community patch release the selected game and channel
/// installed, else the newest note.
/// Nothing changes before the feed loads, so the card keeps what it shows.
pub(super) fn apply_feed_note(ui: &App, s: &Shared) {
    if s.feed_notes.is_empty() {
        return;
    }
    let releases: Vec<&str> = s
        .home
        .iter()
        .flat_map(|home| {
            [
                home.channel_release.as_deref(),
                home.client_release.as_deref(),
            ]
        })
        .flatten()
        .collect();
    let patch = s
        .launcher
        .as_ref()
        .filter(|launcher| launcher.community_patch_wanted())
        .and_then(|launcher| launcher.community_patch_recorded(&s.paths));
    let note = patch_notes_feed::pick(&s.feed_notes, &releases, patch.as_deref());
    patch_notes_feed::apply(ui, note, s.feed_language);
}

/// Reads the executable and patch file on a blocking worker, then updates the home facts. A
/// patch hash that is not known locally is resolved against the GitHub releases afterwards.
pub(super) fn spawn_home_refresh(ui: &App, state: &State) {
    let (paths, updater, game, game_dir, use_test_client, new_client, runtime, patch) = {
        let s = state.borrow();
        let Some(launcher) = &s.launcher else {
            return;
        };
        (
            s.paths.clone(),
            s.updater.clone(),
            launcher.game,
            launcher.retail_dir().to_path_buf(),
            launcher.use_test_client(),
            launcher.new_client_allowed(),
            s.runtime.clone(),
            launcher.patch_request(&s.paths, &s.updater),
        )
    };
    let handle = runtime.spawn_blocking(move || {
        let mut home = app_state::gather_home(
            &paths,
            &updater,
            game,
            &game_dir,
            use_test_client,
            new_client,
        );
        home.patch_pack_repair = patch.as_ref().is_some_and(patch_pack::needs_repair);
        home
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok(home) = handle.await else { return };
        let Some(ui) = weak.upgrade() else { return };
        let (patch, enabled) = (home.patch.clone(), home.patch_enabled);
        apply_home(&ui, &mut state.borrow_mut(), home);
        options_ui::home_loaded(&ui, &state, patch, enabled);
        spawn_client_update_check(&ui, &state);
    });
}

/// The machine the one-time cleanup works with: shell links and the shared Easy Anti-Cheat service.
struct CleanupMachine {
    eac: std::sync::Arc<anticheat::eac::EacService>,
    table: std::sync::Arc<dyn genonline_launcher::game::launch::ProcessTable>,
    paths: AppPaths,
}

impl legacy_cleanup::Machine for CleanupMachine {
    fn write_link(&self, link: &Path, target: &Path) -> std::io::Result<()> {
        profile::Active::shortcuts(&shortcut::Folders::default()).write_link(link, target)
    }

    fn remove_old_anticheat_product(&self, folder: &Path) -> Result<(), String> {
        let running = || launch::is_game_running(self.table.as_ref());
        self.eac
            .uninstall_product(folder, anticheat::eac::LEGACY_PRODUCT, &running)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn can_write(&self, folder: &Path) -> bool {
        legacy_cleanup::can_write_in(folder)
    }

    fn old_client_running(&self) -> bool {
        legacy_cleanup::old_client_running(self.table.as_ref())
    }

    fn grant_folder_access(&self, game: detect::Game) -> Result<(), String> {
        use genonline_launcher::{launcher::install, updater::helper::RunasElevator};
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        install::grant_folder_access(&RunasElevator, &exe, &self.paths, game).map_err(|error| {
            match error {
                install::Elevation::Declined => "Declined".to_owned(),
                install::Elevation::Failed(reason) => reason,
            }
        })
    }
}

/// How long the launcher waits for an old client to close by itself: its in-game updater starts
/// the new launcher's setup and then quits.
const OLD_CLIENT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Starts the cleanup of the old client, which must not run while it does: its files are in use
/// and it writes its settings folder again when it exits. An old client that is still running is
/// given [`OLD_CLIENT_WAIT`] to quit, and then the player is asked to close it. Without that the
/// cleanup waits for a later start. A `--data-dir` sandbox never asks: the old client is the real one.
fn begin_legacy_cleanup(ui: &App, state: &State) {
    let (table, runtime, sandbox) = {
        let s = state.borrow();
        (
            s.table.clone(),
            s.runtime.clone(),
            s.paths.override_root().is_some(),
        )
    };
    if sandbox || !legacy_cleanup::old_client_running(table.as_ref()) {
        start_legacy_cleanup(&state.borrow());
        return;
    }
    log::info(
        legacy_cleanup::AREA,
        "The old client runs: waiting for it to close before its files are removed",
    );
    let waiting = table.clone();
    let task = runtime.spawn_blocking(move || {
        let until = std::time::Instant::now() + OLD_CLIENT_WAIT;
        while std::time::Instant::now() < until {
            if !legacy_cleanup::old_client_running(waiting.as_ref()) {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        legacy_cleanup::old_client_running(waiting.as_ref())
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let still_running = task.await.unwrap_or(true);
        if weak.upgrade().is_none() {
            return;
        }
        if !still_running {
            start_legacy_cleanup(&state.borrow());
            return;
        }
        let language = state.borrow().session.language;
        if !ask_to_close_old_client(language) {
            log::info(
                legacy_cleanup::AREA,
                "The old client stays open: its files are removed at a later start",
            );
            return;
        }
        let closing = runtime.spawn_blocking(move || {
            for process in table.processes().unwrap_or_default() {
                if legacy_cleanup::is_old_client_process(&process.name)
                    && let Err(error) =
                        launch::terminate(process.pid, std::time::Duration::from_secs(5))
                {
                    log::error(
                        legacy_cleanup::AREA,
                        &format!("Could not close {}", process.name),
                        &error,
                    );
                }
            }
            legacy_cleanup::old_client_running(table.as_ref())
        });
        if closing.await.unwrap_or(true) {
            return;
        }
        log::info(legacy_cleanup::AREA, "Closed the old client");
        start_legacy_cleanup(&state.borrow());
    });
}

/// Asks whether to close the old client that is still open, and says what is lost.
fn ask_to_close_old_client(language: genonline_launcher::Language) -> bool {
    use genonline_launcher::tr;
    let close = tr!(language, "Close it").to_owned();
    let answer = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title("Generals Online")
        .set_description(tr!(
            language,
            "The old Generals Online is still open. Close it to finish the upgrade? A match or replay running in it ends."
        ))
        .set_buttons(rfd::MessageButtons::OkCancelCustom(
            close.clone(),
            tr!(language, "Not now").to_owned(),
        ))
        .show();
    match answer {
        rfd::MessageDialogResult::Custom(choice) => choice == close,
        answer => answer == rfd::MessageDialogResult::Ok,
    }
}

/// Starts the one-time removal of the old client's leftovers in the background, once per run.
/// A `--data-dir` sandbox never starts it, because it would reach the real service. The settings
/// part also runs in a sandbox, where it only touches the sandbox folders.
fn start_legacy_cleanup(s: &Shared) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    // The settings move before the home and the reconcile read them, and it is quick.
    // The old client's settings stay while it runs: it writes them again when it exits.
    let running =
        s.monitor.poll().running() || legacy_cleanup::old_client_running(s.table.as_ref());
    legacy_cleanup::run_settings(&s.paths, running);
    if s.paths.override_root().is_some() || STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let machine = CleanupMachine {
        eac: s.eac.clone(),
        table: s.table.clone(),
        paths: s.paths.clone(),
    };
    let paths = s.paths.clone();
    let zero_hour = s.session.folder(app_state::Game::ZeroHour);
    let generals = s.session.folder(app_state::Game::Generals);
    std::thread::spawn(move || {
        let folders = legacy_cleanup::Folders {
            zero_hour: zero_hour.as_deref(),
            generals: generals.as_deref(),
        };
        legacy_cleanup::run(&paths, folders, &machine);
    });
}

/// Moves a client that launcher 2026.11.1 installed flat into the version layout before the home
/// reads it (`adopt`), unless the game runs.
pub(super) fn adopt_old_install(s: &Shared) {
    if s.monitor.poll().running() {
        return;
    }
    let saved = std::fs::read(s.paths.launcher_json())
        .ok()
        .and_then(|bytes| {
            settings::json::LauncherSettingsFile::parse(&String::from_utf8_lossy(&bytes)).ok()
        })
        .map_or(Channel::Live, |settings| settings.channel());
    let live = delivery::read_live_games(&layout::live_feed_file(&s.paths));
    genonline_launcher::game::adopt::adopt_all(
        &s.paths,
        |game| s.session.folder(game),
        |game| genonline_launcher::game::adopt::adopted_channel(saved, live.contains(&game)),
    );
}

/// Launcher start and after a channel change, a feed flip or an install, for the new client:
/// returns whether the EOS plugin that Easy Anti-Cheat or EOS P2P needs is missing, so a Repair
/// must bring it.
pub(super) fn reconcile_client_plugins(s: &Shared) -> bool {
    let Some(launcher) = s
        .launcher
        .as_ref()
        .filter(|launcher| launcher.runs_new_client(&s.paths))
    else {
        return false;
    };
    client_plugins_at_start(&s.paths, &launcher.anticheat_folder(&s.paths))
}

/// Reruns [`reconcile_client_plugins`] when the client that Play runs may have changed.
/// `repair` is false after an install, so a release without the EOS plugin cannot loop repairs.
pub(super) fn rerun_client_plugins(ui: &App, state: &State, repair: bool) {
    if reconcile_client_plugins(&state.borrow()) && repair {
        dispatch(ui, state, Event::PluginRepairNeeded);
    }
}

/// [`reconcile_client_plugins`] for the new client in `client`.
pub(super) fn client_plugins_at_start(paths: &AppPaths, client: &std::path::Path) -> bool {
    let missing = eos_p2p_on(paths) && !anticheat::eos_plugin_installed(client);
    if missing {
        log::info(
            "Settings",
            "Easy Anti-Cheat or EOS P2P is on without the EOS plugin: repairing",
        );
    }
    missing
}

/// Switches to the launcher home: loads launcher.json, shows the real facts and starts the 1 s
/// game-process timer.
pub(crate) fn enter_launcher(ui: &App, state: &State) {
    {
        let mut s = state.borrow_mut();
        let saved = s.paths.install_store().get();
        let required = s.updater.installation_discovery.validation_file.clone();
        if s.session.fill_game_directory(saved, &required) {
            log::info(
                "Startup",
                "The Zero Hour folder comes from the saved install path",
            );
        }
    }
    adopt_old_install(&state.borrow());
    begin_legacy_cleanup(ui, state);
    {
        let mut s = state.borrow_mut();
        let game_dir = PathBuf::from(&s.session.game_directory);
        let game = s.session.game;
        let mut launcher = LauncherState::load(&s.paths, game_dir.clone(), &s.game_args);
        launcher.game = game;
        launcher.generals_dir = s
            .session
            .folder(app_state::Game::Generals)
            .unwrap_or_default();
        launcher.delivery = !delivery::client_source(&s.updater.delivery)
            .content_keys
            .is_empty();
        if launcher.delivery {
            launcher.new_on_live = delivery::read_live_games(&layout::live_feed_file(&s.paths));
            launcher.test_off = delivery::read_live_games(&layout::test_off_file(&s.paths));
        }
        // Saved like a pick in the window, because a later reread of launcher.json would undo an unsaved one.
        if let Some(channel) = s.start_channel.take()
            && let Err(error) = launcher.set_use_test_client(&s.paths, channel == Channel::Test)
        {
            log::error("Settings", "Could not save the --channel choice", &error);
        }
        ui.set_channel(i32::from(launcher.use_test_client()));
        ui.set_has_test_client(launcher.offers_channel());
        s.launcher = Some(launcher);
        s.page = MainPage::default();
        s.home = None;
        s.home_error = None;
        s.eac_status = None;
        s.eac_message = None;
        apply_page(ui, &s);
        apply_eac(ui, &s);
        // Remember the folder (a Generals-only setup has no Zero Hour folder).
        let required = s.updater.installation_discovery.validation_file.clone();
        if !game_dir.as_os_str().is_empty()
            && let Err(error) =
                detect::persist_if_valid(s.paths.install_store().as_ref(), &game_dir, &required)
        {
            log::error("Startup", "Could not remember the game folder", &error);
        }
    }
    if reconcile_client_plugins(&state.borrow()) {
        dispatch(ui, state, Event::PluginRepairNeeded);
    }
    save_user_data_folder(&state.borrow());
    if !fill_missing_generals(ui, state) {
        save_game_folders(&state.borrow());
        spawn_home_refresh(ui, state);
    }
    spawn_feed_check(ui, state);
    // The home's anti-cheat row needs the service state too (the same check Options runs).
    spawn_eac_inspect(ui, state);
    restart_patch_watcher(ui, state);
    options_ui::spawn_patch_pack_install(state);
    super::workbench_ui::show_playset(ui, state);
    super::workbench_ui::spawn_sync(ui, state, false);
    // 1 s process poll and the 10 s stats refresh. Both only schedule
    // background work. The state machine decides what is actually needed.
    let (weak, shared) = (ui.as_weak(), state.clone());
    let process_timer = Timer::default();
    process_timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(ui) = weak.upgrade() {
            apply_start_request(&ui, &shared);
            spawn_process_poll(&ui, &shared);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let refresh_timer = Timer::default();
    refresh_timer.start(TimerMode::Repeated, Duration::from_secs(10), move || {
        if let Some(ui) = weak.upgrade() {
            dispatch(&ui, &shared, Event::RefreshTick);
        }
    });
    // The settings files the game or the player may change while the launcher runs.
    let (weak, shared) = (ui.as_weak(), state.clone());
    let files = reconcile::store_files(&state.borrow().paths);
    let mut stamps = reconcile::Stamps::default();
    stamps.changed(&files);
    let settings_timer = Timer::default();
    settings_timer.start(TimerMode::Repeated, SETTINGS_POLL, move || {
        if stamps.changed(&files)
            && let Some(ui) = weak.upgrade()
        {
            reconcile_now(&ui, &shared, reconcile::Trigger::StoreChanged);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let client_timer = Timer::default();
    client_timer.start(TimerMode::Repeated, CLIENT_RECHECK, move || {
        if let Some(ui) = weak.upgrade() {
            recheck_client_update(&ui, &shared);
        }
    });
    state.borrow_mut().timers = vec![process_timer, refresh_timer, settings_timer, client_timer];
    reconcile_now(ui, state, reconcile::Trigger::LauncherStart);
    spawn_notes_feed(ui, state);
    // First process check, then the page starts: it loads the stats unless the game runs.
    let (monitor, runtime, minimum, page_game) = {
        let s = state.borrow();
        (
            s.monitor.clone(),
            s.runtime.clone(),
            s.updater.game_runtime.minimum_version.clone(),
            s.launcher.as_ref().map(|launcher| launcher.game),
        )
    };
    // The runtime is read with the first process check, so the home knows it from the start
    // (and the previous helper's report below can attach to it).
    let handle = runtime.spawn_blocking(move || {
        let running = monitor.poll_for(page_game).1.running();
        (running, vcruntime::detect_system(&minimum))
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let (running, runtime_status) = handle
            .await
            .unwrap_or((false, Some(RuntimeStatus::Missing)));
        if let Some(ui) = weak.upgrade() {
            dispatch(
                &ui,
                &shared,
                Event::Entered {
                    game_running: running,
                },
            );
            resume_tasks(&ui, &shared);
            // Before the launcher check answers: a version the previous replacement failed for is
            // not retried by itself.
            selfupdate_ui::report_last_result(&ui, &shared);
            apply_runtime_check(&ui, &shared, runtime_status);
            let last = shared.borrow_mut().last_result.take();
            if let Some(report) = &last
                && report.should_auto_launch()
            {
                log::info(
                    "Game",
                    "The update was started as Update and play: the game starts once the launcher is ready",
                );
                shared.borrow_mut().auto_launch = true;
                maybe_auto_launch(&ui, &shared);
            }
            // The runtime step of the previous helper run: shown in Troubleshooting, and on the
            // home when the runtime is still missing.
            if let Some(runtime) = last.as_ref().and_then(|r| r.runtime.as_ref())
                && let Some(runtime_status) = runtime_status
            {
                let runtime = &runtime.clone().confirmed(runtime_status);
                log::info(
                    genonline_launcher::updater::AREA,
                    &format!(
                        "Runtime setup result: {:?}, the registry now reads {runtime_status:?}",
                        runtime.outcome
                    ),
                );
                let language = shared.borrow().session.language;
                let (line, is_error) = text::runtime_result_line(runtime, language);
                if !line.is_empty() {
                    shared.borrow_mut().runtime_message = Some((line, is_error));
                }
                if runtime.failure_message().is_some() && !runtime_status.needs_install() {
                    // A failed repair leaves the runtime in place, so the home has nothing to show.
                    show_troubleshooting(&ui);
                    apply_page(&ui, &shared.borrow());
                } else if runtime.failure_message().is_some() {
                    dispatch(
                        &ui,
                        &shared,
                        Event::LastRuntimeFailed {
                            message: text::runtime_failure_text(runtime, language),
                        },
                    );
                } else {
                    apply_page(&ui, &shared.borrow());
                }
            }
        }
    });
}

/// Stops the running Community Patch watcher (if any) and starts one for the current patch
/// location. Every file event invalidates the detector's cache at once. 650 ms after the last
/// event the detection runs again off the UI thread and the home fact and the Content tab are
/// updated.
pub(super) fn restart_patch_watcher(ui: &App, state: &State) {
    // Drop the old watcher first: its thread and the UI task below end with it.
    state.borrow_mut().patch_watcher = None;
    let detector = state.borrow().options.patch_detector();
    let (events, mut settled) = tokio::sync::mpsc::unbounded_channel::<()>();
    let invalidate = detector.clone();
    let started = PatchWatcher::start(
        detector.patch_file(),
        move || invalidate.invalidate(),
        move || {
            let _ = events.send(());
        },
    );
    match started {
        Ok(watcher) => {
            state.borrow_mut().patch_watcher = Some(watcher);
            let (weak, shared) = (ui.as_weak(), state.clone());
            let _ = slint::spawn_local(async move {
                // Ends when the watcher (and with it the sender) is dropped.
                while settled.recv().await.is_some() {
                    let Some(ui) = weak.upgrade() else { return };
                    options_ui::patch_file_changed(&ui, &shared);
                }
            });
        }
        Err(error) => log::warning(
            "Community patch",
            &format!("The patch file cannot be watched: {error}"),
        ),
    }
}

pub(super) fn enter_game_stage(shared: &mut Shared) {
    let store = shared.paths.install_store();
    let sources = SystemSources {
        store: store.as_ref(),
    };
    let info = &shared.updater.installation_discovery;
    let zero_hour =
        detect::find_candidates(&sources, &info.validation_file, &info.steam_game_directory);
    let generals = if app_state::GENERALS_ENABLED {
        detect::find_generals_candidates(&sources, &info.steam_game_directory)
    } else {
        Vec::new()
    };
    shared
        .session
        .set_detected(app_state::Game::ZeroHour, &zero_hour);
    shared
        .session
        .set_detected(app_state::Game::Generals, &generals);
}

/// After the Games step: finds the common problems of the chosen folders off the UI
/// thread (`app_state::find_common_fixes`: the folder access preview from the machine's `HKLM`
/// records, and the retail INI check of each chosen folder). The result is kept only while the chosen
/// folders are still the ones it was found for. An upgrade does nothing with the games.
pub(super) fn spawn_fix_check(ui: &App, state: &State) {
    let (choice, runtime) = {
        let mut s = state.borrow_mut();
        s.session.fixes = app_state::CommonFixes::default();
        if s.session.upgrade {
            return;
        }
        let Ok(choice) = s.session.choice() else {
            return;
        };
        (choice, s.runtime.clone())
    };
    let (generals, zero_hour) = (choice.generals_directory, choice.game_directory);
    let handle = runtime.spawn_blocking(move || {
        let probe = app_state::SystemFixProbe::new();
        app_state::find_common_fixes(generals.as_deref(), zero_hour.as_deref(), &probe)
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok(fixes) = handle.await else { return };
        let Some(ui) = weak.upgrade() else { return };
        let mut s = state.borrow_mut();
        let current = s
            .session
            .choice()
            .map(|c| (c.generals_directory, c.game_directory));
        if s.session.upgrade || current.ok().as_ref() != Some(&fixes.checked) {
            return;
        }
        log::info(
            "Setup",
            &format!(
                "Common problems: write access {:?}, retail INI fixes {:?}, changed archives {:?}",
                fixes.write_access,
                fixes
                    .ini
                    .iter()
                    .map(|fix| (fix.game, fix.files.len(), fix.blocked))
                    .collect::<Vec<_>>(),
                fixes.changed_archives
            ),
        );
        s.session.fixes = fixes;
        if matches!(s.session.stage, Stage::AntiCheat | Stage::Ready) {
            refresh(&ui, &s);
        }
    });
}

pub(crate) fn wire_launcher(ui: &App, state: &State) {
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_play(move || {
        if let Some(ui) = weak.upgrade() {
            press_button(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<UpdateBanner>().on_action_clicked(move || {
        let Some(ui) = weak.upgrade() else { return };
        let action = shared.borrow().page.launcher_action();
        match action {
            Some((LauncherAction::Update | LauncherAction::Retry, true)) => {
                dispatch(&ui, &shared, Event::LauncherUpdateRequested);
            }
            Some((LauncherAction::RestartNow, true)) => {
                dispatch(&ui, &shared, Event::LauncherRestartNow);
            }
            _ => {}
        }
    });

    // The link at the end of the home's line.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_status_link(move || {
        let Some(ui) = weak.upgrade() else { return };
        let link = home_view(&shared.borrow()).link;
        if let Some(link) = link.filter(|link| link.enabled) {
            home_action(&ui, &shared, link.action);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_secondary_action(move || {
        let Some(ui) = weak.upgrade() else { return };
        if let Some(install) = shared.borrow().game_install.as_ref().filter(|i| i.running) {
            install.cancel.cancel();
            return;
        }
        let (secondary, enabled) = shared.borrow().page.secondary();
        if !enabled {
            return;
        }
        match secondary {
            Secondary::PlayAnyway => launch_game(&ui, &shared),
            Secondary::Cancel => dispatch(&ui, &shared, Event::CancelRequested),
            Secondary::None => {}
        }
    });

    ui.on_open_feed_note(move |url| {
        if let Err(error) = shell::open_url(&url) {
            log::warning(
                "Launcher",
                &format!("Could not open the patch notes: {error}"),
            );
        }
    });

    // Setup's links: 0 the Rules, 1 the Privacy Policy (`legal_pages` of the
    // configuration).
    let shared = state.clone();
    ui.on_open_agreement(move |index| {
        let pages = shared.borrow().updater.legal_pages.clone();
        let url = if index == 0 {
            pages.rules_url
        } else {
            pages.privacy_url
        };
        if let Err(error) = shell::open_url(&url) {
            log::warning("Setup", &format!("Could not open {url}: {error}"));
        }
    });
    ui.on_open_discord(|| {
        if let Err(error) = shell::open_url(shell::SUPPORT_URL) {
            log::warning(
                "Launcher",
                &format!("Could not open the Discord link: {error}"),
            );
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_options_opened(move || {
        if let Some(ui) = weak.upgrade() {
            reconcile_now(&ui, &shared, reconcile::Trigger::OptionsOpened);
            fill_missing_generals(&ui, &shared);
            // The client.json message of an earlier visit does not carry over.
            ui.global::<ContentInfo>()
                .set_anticheat_message(SharedString::default());
            spawn_eac_inspect(&ui, &shared);
            spawn_runtime_check(&ui, &shared);
            options_ui::opened(&ui, &shared);
            prefs_ui::opened(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_eac_action(move || {
        if let Some(ui) = weak.upgrade() {
            options_ui::ask_repair(&ui, &shared, options_ui::RepairAsk::Anticheat);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_confirm_repair(move || {
        if let Some(ui) = weak.upgrade() {
            options_ui::confirm_repair(&ui, &shared);
        }
    });
    let shared = state.clone();
    ui.on_cancel_repair(move || options_ui::cancel_repair(&shared));

    ui.global::<Workbench>()
        .set_mods_offered(cfg!(feature = "mod-store"));

    // Each page's list or thumbnail view: brought back, and saved when one changes.
    {
        use genonline_launcher::launcher::window_place::{self, Views as Saved};
        let path = state.borrow().paths.ui_state();
        let saved = window_place::load_views(&path);
        let views = ui.global::<Views>();
        views.set_replays_grid(saved.replays_grid);
        views.set_maps_grid(saved.maps_grid);
        views.set_catalog_grid(saved.catalog_grid);
        let weak = ui.as_weak();
        views.on_changed(move || {
            let Some(ui) = weak.upgrade() else { return };
            let views = ui.global::<Views>();
            let choice = Saved {
                replays_grid: views.get_replays_grid(),
                maps_grid: views.get_maps_grid(),
                catalog_grid: views.get_catalog_grid(),
            };
            if let Err(error) = window_place::save_views(&path, choice) {
                log::error("Settings", "Could not save the page views", &error);
            }
        });
    }

    // The game of the rail: remembered for the next start (only real changes are written).
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_game_changed(move |index| {
        let mut s = shared.borrow_mut();
        let game = app_state::Game::from_index(index);
        if s.session.game == game {
            return;
        }
        s.session.game = game;
        if let Err(error) = app_state::save_ui_state(&s.paths.ui_state(), s.session.language, game)
        {
            log::error("Settings", "Could not save the selected game", &error);
        }
        let Some(launcher) = s.launcher.as_mut() else {
            return;
        };
        launcher.game = game;
        let has_test_client = launcher.offers_channel();
        s.home = None;
        s.home_error = None;
        drop(s);
        if let Some(ui) = weak.upgrade() {
            ui.set_has_test_client(has_test_client);
            // The home names the playset of the new rail game.
            super::workbench_ui::show_playset(&ui, &shared);
            if !fill_missing_generals(&ui, &shared) {
                spawn_home_refresh(&ui, &shared);
            }
            spawn_eac_inspect(&ui, &shared);
        }
    });

    // Options > Content & plugins: the anti-cheat provider, written to settings.json at once.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<ContentInfo>()
        .on_anticheat_selected(move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let (provider, shown, paths, language) = {
                let s = shared.borrow();
                let Some(home) = &s.home else { return };
                let Some(provider) = usize::try_from(index)
                    .ok()
                    .and_then(|i| anticheat::PROVIDERS.get(i).copied())
                else {
                    return;
                };
                (
                    provider,
                    home.anticheat_choice.to_owned(),
                    s.paths.clone(),
                    s.session.language,
                )
            };
            let Some(saved) = pick_anticheat(&paths, provider, &shown) else {
                return;
            };
            log::info(
                "Settings",
                &format!("Anti-cheat provider: {saved:?} {provider}"),
            );
            ui.global::<ContentInfo>()
                .set_anticheat_message(client_save_message(saved, language).into());
            // Re-read what is saved: the picker and the home follow the file.
            spawn_home_refresh(&ui, &shared);
        });

    // Options > Content & plugins: "Automatically update the game", saved at once. Turned on, an
    // update already found installs now.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<ContentInfo>()
        .on_auto_update_toggled(move |on| {
            let Some(ui) = weak.upgrade() else { return };
            let saved = {
                let mut s = shared.borrow_mut();
                let s = &mut *s;
                let Some(launcher) = s.launcher.as_mut() else {
                    return;
                };
                if let Err(error) = launcher.set_auto_update(&s.paths, on) {
                    log::error(
                        "Settings",
                        "Could not save the automatic update choice",
                        &error,
                    );
                }
                launcher.launcher.auto_update()
            };
            log::info("Settings", &format!("Automatic game updates: {saved}"));
            ui.global::<ContentInfo>().set_auto_update(saved);
            after_client_check(&ui, &shared);
        });

    // The Workbench page lists its items when it opens, and a button flips one item.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_opened(move || {
        if let Some(ui) = weak.upgrade() {
            ui.global::<Workbench>()
                .set_mods_message(SharedString::default());
            super::workbench_ui::refresh(&ui, &shared);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_toggle(move |name| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::toggle(&ui, &shared, name.as_str());
        }
    });
    // The channel switch of the page is Home's: it changes the same setting, then lists again.
    ui.global::<Workbench>().on_pick_channel({
        let (weak, shared) = (ui.as_weak(), state.clone());
        move |test| {
            let Some(ui) = weak.upgrade() else { return };
            let index = i32::from(test);
            if ui.get_channel() != index {
                ui.set_channel(index);
                ui.invoke_channel_changed(index);
            }
            super::workbench_ui::refresh(&ui, &shared);
        }
    });
    // The load order.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_pick_patch({
        let (weak, shared) = (ui.as_weak(), state.clone());
        move |index| {
            if let Some(ui) = weak.upgrade() {
                super::workbench_ui::pick_patch(&ui, &shared, index);
            }
        }
    });
    ui.global::<Workbench>().on_move(move |name, steps| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::move_addon(&ui, &shared, name.as_str(), steps);
        }
    });
    // Your mods: on, off, the load order, Add mod and Open folder.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_toggle_mod(move |name| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::toggle_mod(&ui, &shared, name.as_str());
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_move_mod(move |name, steps| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::move_mod(&ui, &shared, name.as_str(), steps);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let (weak_exclude, shared_exclude) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_add_exclude(move |text| {
        if let Some(ui) = weak_exclude.upgrade() {
            super::workbench_ui::add_exclude(&ui, &shared_exclude, text.as_str());
        }
    });
    let (weak_exclude, shared_exclude) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_remove_exclude(move |index| {
        if let Some(ui) = weak_exclude.upgrade() {
            super::workbench_ui::remove_exclude(&ui, &shared_exclude, index);
        }
    });
    ui.global::<Workbench>().on_add_mod(move |folder| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::add_mod(&ui, &shared, folder);
        }
    });
    let shared = state.clone();
    ui.global::<Workbench>()
        .on_open_mods(move || super::workbench_ui::open_mods(&shared));
    // Community mods: on, off, the load order and Delete; Browse mods fetches the catalog, installs
    // with Cancel and opens the authors' pages.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_toggle_catalog(move |id| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::toggle_catalog(&ui, &shared, id.as_str());
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_move_catalog(move |id, steps| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::move_catalog(&ui, &shared, id.as_str(), steps);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_delete_mod(move |name| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::delete_mod(&ui, &shared, name.as_str());
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_delete_catalog(move |id| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::delete_catalog(&ui, &shared, id.as_str());
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_browse(move || {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::browse(&ui, &shared);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_play_mod(move |game, id| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::play_mod(&ui, &shared, game, id.as_str());
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_leave_mod(move || {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::leave_mod(&ui, &shared);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_open_mod_link(move |which| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::open_mod_link(&ui, &shared, which.as_str());
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Workbench>().on_install_catalog(move |index| {
        if let Some(ui) = weak.upgrade() {
            super::workbench_ui::install_catalog(&ui, &shared, index);
        }
    });
    ui.global::<Workbench>()
        .on_open_link(|index, which| super::workbench_ui::open_link(index, which.as_str()));
    ui.global::<Workbench>()
        .on_cancel_install(super::workbench_ui::cancel_install);

    // Options > Content & plugins: EOS P2P, written to client.json at once. Turning it on without
    // the EOS plugin installs it through Repair, like the Repair installation button.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<ContentInfo>().on_eos_p2p_toggled(move |on| {
        let Some(ui) = weak.upgrade() else { return };
        let (client_json, plugin_installed, options_enabled, language) = {
            let s = shared.borrow();
            let Some(home) = &s.home else { return };
            (
                s.paths.client_json(),
                // Without a client there is nothing to repair: the install brings the plugin.
                home.eos_plugin_installed || !home.new_client,
                s.page.options_enabled(),
                s.session.language,
            )
        };
        let outcome = save_client_json(&client_json, |path| {
            settings::client::save_eos_p2p(path, on)
        });
        ui.global::<ContentInfo>()
            .set_anticheat_message(client_save_message(outcome, language).into());
        if outcome != ClientSave::Saved {
            // Show what is actually saved.
            spawn_home_refresh(&ui, &shared);
            return;
        }
        log::info("Settings", &format!("EOS P2P: {on}"));
        // The switch follows the file at once (a Repair refreshes the home only when it ends).
        if let Some(home) = shared.borrow_mut().home.as_mut() {
            home.eos_p2p = on;
        }
        ui.global::<ContentInfo>().set_eos_p2p(on);
        if anticheat::eos_p2p_needs_repair(on, plugin_installed, options_enabled) {
            log::info("Settings", "EOS P2P is on without its plugin: repairing");
            ui.set_launcher_view(0);
            dispatch(&ui, &shared, Event::RepairRequested);
        } else {
            spawn_home_refresh(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_repair_compat(move || {
        if let Some(ui) = weak.upgrade() {
            super::compat::repair_all_users(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_play_offline(move || {
        if let Some(ui) = weak.upgrade() {
            launch_game(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_channel_changed(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = shared.borrow_mut();
            let language = s.session.language;
            let paths = s.paths.clone();
            let Some(launcher) = s.launcher.as_mut() else {
                return;
            };
            let saved = launcher.set_use_test_client(&paths, index == 1);
            if let Err(error) = &saved {
                log::error("Settings", "Could not save the client channel", error);
                // Show what is actually saved.
                ui.set_channel(i32::from(launcher.use_test_client()));
            }
            s.home_error = saved
                .err()
                .map(|error| text::HomeError::channel(&error, language));
            s.client_update.clear();
            apply_home_view(&ui, &s);
        }
        rerun_client_plugins(&ui, &shared, true);
        // The other client may use another Easy Anti-Cheat launcher and product.
        spawn_home_refresh(&ui, &shared);
        spawn_eac_inspect(&ui, &shared);
    });
}

/// The options a second start left (`start_request`), applied as if this launcher had been
/// started with them: the game and channel are picked like clicks, and `--play` starts the game
/// once the home offers Play.
fn apply_start_request(ui: &App, state: &State) {
    let path = state.borrow().paths.start_request();
    let Some(args) = start_request::take(&path, SystemTime::now()) else {
        return;
    };
    let cli = match parse_cli(args) {
        Ok(cli) => cli,
        Err(error) => {
            log::warning(
                "Startup",
                &format!("Ignored the options of a second start: {error}"),
            );
            return;
        }
    };
    log::info("Startup", "A second start passed its options on");
    if let Some(game) = cli.game
        && state.borrow().session.game != game
    {
        ui.set_game(game.index());
        ui.invoke_game_changed(game.index());
    }
    if let Some(channel) = cli.channel {
        let index = i32::from(channel == Channel::Test);
        let offered = state
            .borrow()
            .launcher
            .as_ref()
            .is_some_and(LauncherState::offers_channel);
        if !offered {
            log::warning(
                "Startup",
                "A second start asked for a channel this game does not offer",
            );
        } else if ui.get_channel() != index {
            ui.set_channel(index);
            ui.invoke_channel_changed(index);
        }
    }
    if !cli.game_args.is_empty() {
        state.borrow_mut().game_args = cli.game_args;
    }
    if cli.play {
        {
            let mut s = state.borrow_mut();
            s.auto_launch = true;
            s.ask_offline = true;
        }
        maybe_auto_launch(ui, state);
    }
}

/// Easy Anti-Cheat can protect the launch of the client of the rail: the system needs no service,
/// or its own product is installed in the service. Until that is known, the service being there
/// at all counts.
pub(super) fn eac_ready(shared: &Shared) -> bool {
    if !shared.session.eac_service {
        return true;
    }
    match shared.eac_status {
        Some(EacStatus::Installed) => true,
        Some(EacStatus::NotInstalled | EacStatus::NotInstalledNoSetup) => false,
        _ => EacLocations::service_setup().is_some(),
    }
}

/// Every game start waits for the page, the anti-cheat setup and a client install or repair,
/// which move files the game reads.
pub(super) fn launch_open(shared: &Shared) -> bool {
    shared.page.can_play()
        && !shared.eac_busy
        && shared.client_move.is_none()
        && !shared
            .game_install
            .as_ref()
            .is_some_and(|install| install.running)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Launcher start: the old object form is rewritten from the recorded choice, a matching
    /// list is left alone, nothing is written while the game runs, and a missing EOS plugin asks
    /// for a Repair while Easy Anti-Cheat or EOS P2P is on.
    #[test]
    fn the_launcher_start_asks_for_a_repair_only_when_the_eos_plugin_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let client = dir.path().join("client");
        std::fs::create_dir_all(paths.client_json().parent().unwrap()).unwrap();
        let eac = r#"{"schema_version":1,"plugins":[{"name":"genonline_eos","anticheat":true,"transport":true}]}"#;
        std::fs::write(paths.client_json(), eac).unwrap();
        assert!(client_plugins_at_start(&paths, &client));
        let plugin = client.join("plugins").join("genonline_eos");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(plugin.join("plugin.dll"), "dll").unwrap();
        std::fs::write(plugin.join("plugin.manifest"), "{}").unwrap();
        assert!(!client_plugins_at_start(&paths, &client));
        // GenOnline Anti-Cheat with EOS P2P off needs no plugin.
        std::fs::write(paths.client_json(), r#"{"schema_version":1,"plugins":[]}"#).unwrap();
        std::fs::remove_dir_all(&plugin).unwrap();
        assert!(!client_plugins_at_start(&paths, &client));
    }
}
