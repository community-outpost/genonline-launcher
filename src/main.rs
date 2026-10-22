// No console window for release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use generals_online_prototype::{
    Language, Session, Stage,
    api::{self, StatsClient},
    app_state::{self, GameMonitor, Home, LauncherState, SetupChoice},
    config::UpdaterSettings,
    controlbar::ControlBarPro,
    detect::{self, Candidate as DetectedFolder, SystemSources},
    eac::{EacError, EacLocations, EacService, EacStatus, SystemEacRunner},
    log,
    main_page::{Effect, Event, MainPage, Network, View},
    mapcache,
    patch::{PatchDetector, ReleaseClient},
    paths::AppPaths,
    process::{self, ProcessTable, SystemProcessTable, SystemSpawner},
    restart, text,
    version::{self, PatchStatus},
};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::{
    cell::RefCell,
    ffi::OsString,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

slint::include_modules!();

mod options_ui;
mod prefs_ui;

/// At most this many detected folders are offered as cards.
const MAX_CANDIDATE_CARDS: usize = 2;

struct Cli {
    data_dir: Option<PathBuf>,
    /// Everything except `--data-dir`, forwarded to the game verbatim.
    game_args: Vec<OsString>,
}

fn parse_cli(args: Vec<OsString>) -> Result<Cli, String> {
    let mut data_dir = None;
    let mut game_args = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--data-dir" {
            let path = iter
                .next()
                .ok_or("--data-dir needs an absolute, dedicated scratch directory")?;
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err("--data-dir must be an absolute, dedicated scratch directory".into());
            }
            data_dir = Some(path);
        } else {
            game_args.push(arg);
        }
    }
    Ok(Cli {
        data_dir,
        game_args,
    })
}

struct Shared {
    paths: AppPaths,
    updater: UpdaterSettings,
    session: Session,
    game_args: Vec<OsString>,
    detected: Vec<DetectedFolder>,
    review: Option<(Option<String>, PatchStatus)>,
    launcher: Option<LauncherState>,
    monitor: Arc<GameMonitor>,
    table: Arc<dyn ProcessTable>,
    /// Background work (HTTP, process polling, the Easy Anti-Cheat setup) runs here; results
    /// come back through `slint::spawn_local`, so the UI thread never blocks.
    runtime: tokio::runtime::Handle,
    stats: Option<Arc<StatsClient>>,
    eac: Arc<EacService>,
    page: MainPage,
    /// Troubleshooting diagnostics and the Content & plugins tab.
    options: options_ui::OptionsState,
    /// Gameplay, Display, Audio and Social: the settings view-model.
    prefs: prefs_ui::PrefsState,
    /// `None` while the service check runs.
    eac_status: Option<EacStatus>,
    eac_busy: bool,
    /// Result line below the anti-cheat action: text and whether it is an error.
    eac_message: Option<(String, bool)>,
    poll_in_flight: Arc<AtomicBool>,
    timers: Vec<Timer>,
}

type State = Rc<RefCell<Shared>>;

fn set_text(value: impl Into<String>) -> SharedString {
    SharedString::from(value.into())
}

fn refresh(ui: &App, shared: &Shared) {
    let session = &shared.session;
    ui.set_stage(match session.stage {
        Stage::Welcome => 0,
        Stage::Game => 1,
        Stage::Review => 2,
        Stage::Launcher => 3,
    });
    ui.set_language(i32::from(session.language == Language::German));
    ui.set_game_path(set_text(session.game_directory.clone()));
    ui.set_acknowledged(session.acknowledged);
    ui.set_storage_note(set_text(text::storage_note(
        shared.paths.override_root(),
        session.language,
    )));
    let cards: Vec<Candidate> = shared
        .detected
        .iter()
        .take(MAX_CANDIDATE_CARDS)
        .map(|c| Candidate {
            title: set_text(text::origin_title(c.origin, session.language)),
            path: set_text(c.path.to_string_lossy().into_owned()),
            tag: set_text(text::origin_tag(c.origin, session.language)),
        })
        .collect();
    ui.set_candidates(ModelRc::new(VecModel::from(cards)));
    if let Some((release, patch)) = &shared.review {
        apply_pills(ui, release.as_deref(), patch, session.language);
    }
}

fn apply_pills(ui: &App, release: Option<&str>, patch: &PatchStatus, language: Language) {
    let (exe, exe_tone) = text::exe_pill(release, language);
    ui.set_exe_text(set_text(exe));
    ui.set_exe_tone(exe_tone.into());
    let (patch_text, patch_tone) = text::patch_pill(patch, language);
    ui.set_patch_text(set_text(patch_text));
    ui.set_patch_tone(patch_tone.into());
}

fn apply_home(ui: &App, home: &Home, language: Language) {
    apply_pills(ui, home.release.as_deref(), &home.patch, language);
    ui.set_version_text(set_text(text::version_label(home.release.as_deref())));
    ui.set_patch_fact(set_text(text::patch_fact(&home.patch, language)));
    ui.set_anticheat_text(set_text(text::anticheat_fact(
        &home.anticheat_provider,
        home.anticheat_available,
        language,
    )));
    ui.set_anticheat_ready(home.anticheat_available);
}

/// Maps the page state machine onto the home properties.
fn apply_page(ui: &App, shared: &Shared) {
    let (page, language) = (&shared.page, shared.session.language);
    let view = page.view();
    ui.set_game_running(page.game_running);
    ui.set_can_play(page.can_play());
    ui.set_status_title(set_text(if page.game_running {
        text::running_title(language)
    } else {
        ""
    }));
    ui.set_play_text(set_text(text::play_button_label(page, language)));
    ui.set_home_state(match view {
        View::Online => 0,
        View::Checking => 1,
        View::Unavailable => 2,
        View::GameRunning => 3,
    });
    ui.set_home_note(set_text(text::home_note(view, language)));
    ui.set_status_detail(set_text(if view == View::Unavailable {
        text::offline_detail(language)
    } else {
        ""
    }));
    // The counters come from the API only; nothing is shown without a result.
    let stats = page.stats.unwrap_or_default();
    ui.set_chip_text(set_text(if page.stats.is_some() {
        text::players_online(stats.players, language)
    } else {
        String::new()
    }));
    ui.set_lobbies(stats.lobbies.max(0));
    ui.set_lobbies_text(set_text(text::format_count(stats.lobbies, language)));
    ui.set_players_text(set_text(text::format_count(stats.players, language)));
    let (detail, status, tone) = text::network_row(page, language);
    ui.set_net_detail(set_text(detail));
    ui.set_net_status(set_text(status));
    ui.set_net_tone(tone.into());
}

/// Maps the anti-cheat state onto the Troubleshooting row and its Install / Repair button.
fn apply_eac(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let status = shared.eac_status.as_ref();
    let (detail, label, tone) = text::eac_row(status, language);
    ui.set_eac_detail(set_text(detail));
    ui.set_eac_status(set_text(label));
    ui.set_eac_tone(tone.into());
    let (action, enabled) = text::eac_action(status, shared.eac_busy, language);
    ui.set_eac_action_text(set_text(action));
    ui.set_eac_action_enabled(enabled && !shared.page.game_running);
    let (message, is_error) = shared.eac_message.clone().unwrap_or_default();
    ui.set_eac_message(set_text(message));
    ui.set_eac_message_error(is_error);
}

/// Feeds one event to the page state machine, redraws and performs the requested effects.
fn dispatch(ui: &App, state: &State, event: Event) {
    let effects = state.borrow_mut().page.reduce(event);
    apply_page(ui, &state.borrow());
    options_ui::sync_game_state(ui, &mut state.borrow_mut());
    for effect in effects {
        match effect {
            Effect::FetchStats => spawn_stats(ui, state),
            Effect::RefreshHome => spawn_home_refresh(ui, state),
        }
    }
}

/// Runs one stats request in the background (the network probe of spec 8, with the winning
/// protocol persisted to settings.json) and feeds the result back.
fn spawn_stats(ui: &App, state: &State) {
    let (client, settings_path, runtime) = {
        let s = state.borrow();
        (s.stats.clone(), s.paths.settings_json(), s.runtime.clone())
    };
    let Some(client) = client else {
        dispatch(ui, state, Event::StatsFailed);
        return;
    };
    let handle = runtime.spawn(async move {
        let result = client.get_stats(false).await?;
        let for_persist = result.clone();
        let persisted = tokio::task::spawn_blocking(move || {
            api::persist_selection(&settings_path, &for_persist)
        })
        .await;
        if let Ok(Err(error)) = persisted {
            // Statistics still work when the settings file cannot be updated.
            log::warning(
                "Network",
                &format!("Could not save the network selection: {error}"),
            );
        }
        Ok::<_, api::ApiError>(result)
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let spawned = slint::spawn_local(async move {
        let result = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        let event = match result {
            Ok(Ok(result)) => {
                prefs_ui::note_network_selection(
                    &mut state.borrow_mut(),
                    result.http_version_setting(),
                    result.uses_alternative_endpoint,
                );
                Event::StatsSucceeded {
                    stats: result.stats,
                    protocol_label: result.protocol_label(),
                    latency_ms: result.latency_ms,
                }
            }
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

/// One process poll on a blocking worker; at most one at a time.
fn spawn_process_poll(ui: &App, state: &State) {
    let (monitor, runtime, flag) = {
        let s = state.borrow();
        (
            s.monitor.clone(),
            s.runtime.clone(),
            s.poll_in_flight.clone(),
        )
    };
    if flag.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = runtime.spawn_blocking(move || monitor.poll());
    let (weak, shared, release) = (ui.as_weak(), state.clone(), flag.clone());
    let spawned = slint::spawn_local(async move {
        let result = handle.await;
        release.store(false, Ordering::SeqCst);
        if let (Some(ui), Ok(running)) = (weak.upgrade(), result) {
            dispatch(&ui, &shared, Event::GameRunning(running));
        }
    });
    if spawned.is_err() {
        flag.store(false, Ordering::SeqCst);
    }
}

/// Anti-cheat service check, run when Options opens (blocks up to 10 s, so off the UI thread).
fn spawn_eac_inspect(ui: &App, state: &State) {
    let (eac, game_dir, runtime) = {
        let mut s = state.borrow_mut();
        if s.eac_busy {
            return;
        }
        s.eac_status = None;
        apply_eac(ui, &s);
        let Some(launcher) = &s.launcher else { return };
        (s.eac.clone(), launcher.game_dir.clone(), s.runtime.clone())
    };
    let handle = runtime.spawn_blocking(move || eac.inspect(&game_dir));
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let status = handle.await.unwrap_or(EacStatus::CheckFailed);
        let Some(ui) = weak.upgrade() else { return };
        let mut s = state.borrow_mut();
        if !s.eac_busy {
            s.eac_status = Some(status);
            apply_eac(&ui, &s);
        }
    });
}

/// The Install / Repair button: asks Windows for administrator permission (UAC), runs the vendor
/// setup and verifies the result. Only reachable from a user click.
fn spawn_eac_install(ui: &App, state: &State) {
    let (eac, game_dir, runtime, table) = {
        let mut s = state.borrow_mut();
        let clickable = text::eac_action(s.eac_status.as_ref(), s.eac_busy, s.session.language).1;
        let Some(launcher) = &s.launcher else { return };
        if !clickable || s.page.game_running {
            return;
        }
        let game_dir = launcher.game_dir.clone();
        s.eac_busy = true;
        s.eac_message = None;
        apply_eac(ui, &s);
        (s.eac.clone(), game_dir, s.runtime.clone(), s.table.clone())
    };
    let handle = runtime.spawn_blocking(move || {
        eac.change(&game_dir, true, &|| {
            process::is_game_running(table.as_ref())
        })
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        let mut s = state.borrow_mut();
        let language = s.session.language;
        s.eac_busy = false;
        match outcome {
            Ok(Ok(status)) => {
                s.eac_message = Some((text::eac_done_text(&status, language).to_owned(), false));
                s.eac_status = Some(status);
            }
            Ok(Err(error)) => {
                s.eac_message = Some((text::eac_error_text(&error, language), true));
            }
            Err(error) => {
                log::warning("Anti-cheat", &format!("Setup task failed: {error}"));
                s.eac_message =
                    Some((text::eac_error_text(&EacError::NotVerified, language), true));
            }
        }
        apply_eac(&ui, &s);
    });
}

/// Reads the executable and patch file on a blocking worker, then updates the home facts. A
/// patch hash that is not known locally is resolved against the GitHub releases afterwards.
fn spawn_home_refresh(ui: &App, state: &State) {
    let (paths, updater, game_dir, runtime, language) = {
        let s = state.borrow();
        let Some(launcher) = &s.launcher else {
            return;
        };
        (
            s.paths.clone(),
            s.updater.clone(),
            launcher.game_dir.clone(),
            s.runtime.clone(),
            s.session.language,
        )
    };
    let handle =
        runtime.spawn_blocking(move || app_state::gather_home(&paths, &updater, &game_dir));
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok(home) = handle.await else { return };
        let Some(ui) = weak.upgrade() else { return };
        apply_home(&ui, &home, language);
        options_ui::home_loaded(&ui, &state, home.patch.clone());
    });
}

/// Switches to the launcher home: loads launcher.json, shows the real facts and starts the 1 s
/// game-process timer.
fn enter_launcher(ui: &App, state: &State) {
    {
        let mut s = state.borrow_mut();
        let game_dir = PathBuf::from(&s.session.game_directory);
        let launcher = LauncherState::load(&s.paths, game_dir.clone(), &s.game_args);
        ui.set_channel(i32::from(launcher.use_test_client()));
        ui.set_has_test_client(launcher.has_test_client());
        s.launcher = Some(launcher);
        s.page = MainPage::default();
        s.eac_status = None;
        s.eac_message = None;
        apply_page(ui, &s);
        apply_eac(ui, &s);
        // Remember the folder like the C# launcher does on its first load.
        let required = s.updater.installation_discovery.validation_file.clone();
        if let Err(error) =
            detect::persist_if_valid(s.paths.install_store().as_ref(), &game_dir, &required)
        {
            log::error("Startup", "Could not remember the game folder", &error);
        }
        ui.set_version_text(set_text(text::version_label(None)));
        ui.set_patch_fact(SharedString::default());
        ui.set_anticheat_text(SharedString::default());
    }
    spawn_home_refresh(ui, state);
    // 1 s process poll (spec 3) and the 10 s stats refresh (spec 13.5). Both only schedule
    // background work; the state machine decides what is actually needed.
    let (weak, shared) = (ui.as_weak(), state.clone());
    let process_timer = Timer::default();
    process_timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(ui) = weak.upgrade() {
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
    state.borrow_mut().timers = vec![process_timer, refresh_timer];
    // First process check, then the page starts: it loads the stats unless the game runs.
    let (monitor, runtime) = {
        let s = state.borrow();
        (s.monitor.clone(), s.runtime.clone())
    };
    let handle = runtime.spawn_blocking(move || monitor.poll());
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let running = handle.await.unwrap_or(false);
        if let Some(ui) = weak.upgrade() {
            dispatch(
                &ui,
                &shared,
                Event::Entered {
                    game_running: running,
                },
            );
        }
    });
}

fn enter_game_stage(shared: &mut Shared) {
    let store = shared.paths.install_store();
    let sources = SystemSources {
        store: store.as_ref(),
    };
    let info = &shared.updater.installation_discovery;
    shared.detected =
        detect::find_candidates(&sources, &info.validation_file, &info.steam_game_directory);
    if shared.session.game_directory.trim().is_empty()
        && let Some(first) = shared.detected.first()
    {
        shared.session.game_directory = first.path.to_string_lossy().into_owned();
    }
}

fn enter_review_stage(shared: &mut Shared) {
    let facts = version::gather_facts(
        std::path::Path::new(&shared.session.game_directory),
        shared.paths.documents_data(),
        &shared.updater,
        &shared.paths.community_patch_cache(),
    );
    shared.review = Some((facts.release, facts.patch));
}

fn report_startup_error(message: &str) {
    log::global().write(log::Level::Error, "Startup", message, None);
    eprintln!("{message}");
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Generals Online")
        .set_description(message)
        .show();
}

fn main() {
    if let Err(message) = run() {
        report_startup_error(&message);
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let cli = parse_cli(std::env::args_os().skip(1).collect())?;
    let paths = match &cli.data_dir {
        Some(dir) => AppPaths::with_data_dir(dir),
        None => AppPaths::system(),
    };
    log::init(&paths.logs_dir());
    std::panic::set_hook(Box::new(|info| {
        log::global().write(log::Level::Error, "Panic", &info.to_string(), None);
    }));
    let updater = UpdaterSettings::load_validated().map_err(|e| e.to_string())?;
    let session = app_state::initial_session(&paths, &updater);
    log::info("Startup", &format!("Starting in {:?}", session.stage));

    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()
        .map_err(|e| e.to_string())?;
    let ui = App::new().map_err(|e| e.to_string())?;
    ui.set_play_text(set_text(text::play_label(session.language)));
    // Spec 7: a pending Windows restart is announced at startup.
    if let Some(pending) = restart::pending_now(&paths.pending_restart()) {
        log::warning(
            "Restart",
            &format!("Windows restart pending for {}", pending.component),
        );
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Generals Online")
            .set_description(text::restart_notice(&pending.component, session.language))
            .show();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let stats = match StatsClient::from_settings(&updater) {
        Ok(client) => Some(Arc::new(client)),
        Err(error) => {
            log::error("Network", "Could not create the HTTP client", &error);
            None
        }
    };
    let eac = Arc::new(EacService::new(
        Arc::new(SystemEacRunner),
        EacLocations::system(paths.local_root()),
        paths.pending_restart(),
        updater.easy_anticheat.product_id.clone(),
    ));
    let table: Arc<dyn ProcessTable> = Arc::new(SystemProcessTable);
    // Spec 9.1: the map cache is checked at startup, before the window is shown.
    mapcache::repair_automatically(
        paths.documents_data(),
        process::is_game_running(table.as_ref()),
    );
    let release_client = match ReleaseClient::new(&updater.community_patch) {
        Ok(client) => Some(client),
        Err(error) => {
            log::error(
                "Community patch",
                "Could not create the HTTP client",
                &error,
            );
            None
        }
    };
    let patch = Arc::new(PatchDetector::new(
        &updater,
        paths.documents_data(),
        paths.community_patch_cache(),
        release_client,
    ));
    let control_bar =
        Arc::new(ControlBarPro::new(paths.control_bar_state()).map_err(|e| e.to_string())?);
    let start_in_launcher = session.stage == Stage::Launcher;
    let state: State = Rc::new(RefCell::new(Shared {
        paths,
        updater,
        session,
        game_args: cli.game_args,
        detected: Vec::new(),
        review: None,
        launcher: None,
        monitor: Arc::new(GameMonitor::new(table.clone())),
        table,
        runtime: runtime.handle().clone(),
        stats,
        eac,
        page: MainPage::default(),
        options: options_ui::OptionsState::new(patch, control_bar),
        prefs: prefs_ui::PrefsState::new(),
        eac_status: None,
        eac_busy: false,
        eac_message: None,
        poll_in_flight: Arc::new(AtomicBool::new(false)),
        timers: Vec::new(),
    }));
    refresh(&ui, &state.borrow());
    if start_in_launcher {
        enter_launcher(&ui, &state);
    }
    wire_setup(&ui, &state);
    wire_launcher(&ui, &state);
    options_ui::wire(&ui, &state);
    prefs_ui::wire(&ui, &state);
    let result = ui.run().map_err(|e| e.to_string());
    // Do not wait for a slow request or setup check on exit.
    runtime.shutdown_background();
    result
}

fn wire_setup(ui: &App, state: &State) {
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_advance(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.session.set_game_directory(&ui.get_game_path());
        let language = s.session.language;
        match s.session.advance() {
            Ok(()) => {
                ui.set_error_message(SharedString::default());
                match s.session.stage {
                    Stage::Game => enter_game_stage(&mut s),
                    Stage::Review => enter_review_stage(&mut s),
                    _ => {}
                }
            }
            Err(e) => ui.set_error_message(set_text(text::validation_text(e, language))),
        }
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_go_back(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.session.set_game_directory(&ui.get_game_path());
        s.session.back();
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_language_changed(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.session.set_game_directory(&ui.get_game_path());
        s.session.acknowledged = ui.get_acknowledged();
        s.session.language = if index == 1 {
            Language::German
        } else {
            Language::English
        };
        ui.set_play_text(set_text(text::play_label(s.session.language)));
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_browse(move || {
        let Some(ui) = weak.upgrade() else { return };
        let language = shared.borrow().session.language;
        let mut dialog = rfd::FileDialog::new().set_title(if language == Language::German {
            "Command & Conquer: Generals – Zero Hour suchen"
        } else {
            "Locate Command & Conquer: Generals – Zero Hour"
        });
        let current = PathBuf::from(ui.get_game_path().as_str());
        if current.is_dir() {
            dialog = dialog.set_directory(current);
        }
        let Some(picked) = dialog.pick_folder() else {
            return;
        };
        let mut s = shared.borrow_mut();
        s.session.set_game_directory(&picked.to_string_lossy());
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_pick_candidate(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        let Some(path) = usize::try_from(index)
            .ok()
            .and_then(|i| s.detected.get(i))
            .map(|c| c.path.to_string_lossy().into_owned())
        else {
            return;
        };
        s.session.set_game_directory(&path);
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    // "Finish setup" (the callback keeps its prototype name `create-profile`).
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_create_profile(move || {
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = shared.borrow_mut();
            s.session.acknowledged = ui.get_acknowledged();
            let language = s.session.language;
            let choice: SetupChoice = match s.session.choice() {
                Ok(choice) => choice,
                Err(e) => {
                    ui.set_error_message(set_text(text::validation_text(e, language)));
                    return;
                }
            };
            if let Err(error) = app_state::finish_setup(&s.paths, &s.updater, &choice) {
                log::error("Setup", "Could not save the setup", &error);
                ui.set_error_message(set_text(text::save_failed_text(&error, language)));
                return;
            }
            log::info("Setup", "Setup finished");
            s.session.complete();
            ui.set_error_message(SharedString::default());
        }
        enter_launcher(&ui, &shared);
        refresh(&ui, &shared.borrow());
    });
}

fn wire_launcher(ui: &App, state: &State) {
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_play(move || {
        let Some(ui) = weak.upgrade() else { return };
        let outcome = {
            let s = shared.borrow();
            let language = s.session.language;
            let Some(launcher) = &s.launcher else { return };
            if !s.page.can_play() {
                return;
            }
            // Spec 9.1: the map cache is checked before every launch (the game is not running here).
            mapcache::repair_automatically(s.paths.documents_data(), false);
            // Offline (server unavailable) launches without Easy Anti-Cheat (spec 13.5).
            let outcome = launcher
                .plan_play(&s.paths, &s.game_args, s.page.offline())
                .and_then(|plan| s.monitor.launch(&plan, &SystemSpawner));
            outcome.map_err(|error| {
                log::error("Game", "Game launch failed", &error);
                text::launch_error_text(&error, language)
            })
        };
        match outcome {
            Ok(()) => {
                ui.set_launch_error(SharedString::default());
                dispatch(&ui, &shared, Event::GameRunning(true));
            }
            Err(message) => ui.set_launch_error(set_text(message)),
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_options_opened(move || {
        if let Some(ui) = weak.upgrade() {
            spawn_eac_inspect(&ui, &shared);
            options_ui::opened(&ui, &shared);
            prefs_ui::opened(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_eac_action(move || {
        if let Some(ui) = weak.upgrade() {
            spawn_eac_install(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_channel_changed(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        let language = s.session.language;
        let paths = s.paths.clone();
        let Some(launcher) = s.launcher.as_mut() else {
            return;
        };
        match launcher.set_use_test_client(&paths, index == 1) {
            Ok(()) => ui.set_launch_error(SharedString::default()),
            Err(error) => {
                log::error("Settings", "Could not save the client channel", &error);
                // Show what is actually saved.
                ui.set_channel(i32::from(launcher.use_test_client()));
                let summary = if language == Language::German {
                    "Der Client-Kanal konnte nicht gespeichert werden"
                } else {
                    "Could not save the client channel"
                };
                ui.set_launch_error(set_text(format!("{summary}: {error}")));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn data_dir_is_extracted_and_everything_else_is_forwarded() {
        let cli = parse_cli(args(&["-win", "--data-dir", "C:\\scratch", "-xres", "800"])).unwrap();
        assert_eq!(cli.data_dir, Some(PathBuf::from("C:\\scratch")));
        assert_eq!(cli.game_args, args(&["-win", "-xres", "800"]));
        assert!(parse_cli(args(&[])).unwrap().data_dir.is_none());
    }

    #[test]
    fn data_dir_must_be_absolute_and_present() {
        assert!(parse_cli(args(&["--data-dir", "relative"])).is_err());
        assert!(parse_cli(args(&["--data-dir"])).is_err());
    }
}
