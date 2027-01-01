// No console window for release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use genonline_launcher::{
    Stage,
    anticheat::{
        eac::{EacLocations, EacService, SystemEacRunner},
        restart,
    },
    game::{
        launch::{self, ProcessTable, SystemProcessTable},
        legacy,
        patch::PatchDetector,
        paths::AppPaths,
    },
    launcher::{
        app_state::{self, GameMonitor},
        main_page::{ClientUpdateCheck, MainPage},
        reconcile, role, single_instance, uninstall,
    },
    online::{api::StatsClient, crash_report},
    platform::{
        desktop_entry::DesktopEntry,
        dll_search, log,
        profile::{self, Profile},
        unelevated,
    },
    settings::config::UpdaterSettings,
    text,
    ui::*,
    updater::{self, Cancel, helper, prepare, result, selfupdate},
};
use gui::{
    cli::{Mode, mode, parse_cli},
    client_update::recheck_client_update,
    home::refresh,
    launcher::{LAUNCHER_STAGE, enter_launcher, wire_launcher},
    library_ui, options_ui,
    poll::reconcile_now,
    prefs_ui,
    renderer::{install_fps_probe, select_software_renderer},
    selfupdate_ui,
    setup::{
        ask_other_build, check_old_install, clock_seed, confirm_local_data, has_eac_service,
        has_shortcut_places, pick_backgrounds, show_same_build_notice, wire_setup,
    },
    shared::{Shared, State, set_text},
    start_request, steam_ui,
    tasks::{record_running_tasks, running_tasks},
    update::create_update_client,
    window_ui, workbench_ui,
};
use slint::ComponentHandle;
use std::{
    cell::RefCell,
    ffi::OsString,
    path::Path,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
    time::SystemTime,
};

mod gui;
// The delay-load hook is only installed in the Windows 7 build. Elsewhere only its tests use it.
#[cfg(windows)]
#[cfg_attr(not(any(target_vendor = "win7", test)), allow(dead_code))]
mod win7_compat;

fn install_panic_hook(paths: &AppPaths) {
    crash_report::set_enabled(crash_report::enabled_in(&paths.launcher_json()));
    std::panic::set_hook(Box::new(|info| {
        log::global().write(log::Level::Error, "Panic", &info.to_string(), None);
        crash_report::report_panic(info);
    }));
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
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match mode(&args) {
        Mode::Helper => {
            // Elevated: never load a DLL from the user-writable folder the helper runs from.
            let dll_search = dll_search::restrict_to_system32();
            std::process::exit(run_helper(&args, dll_search));
        }
        Mode::Uninstall => std::process::exit(run_uninstall(&args)),
        Mode::ReplaceLauncher => std::process::exit(run_replace_launcher(&args)),
        Mode::Launcher => {}
    }
    if let Err(message) = run() {
        report_startup_error(&message);
        std::process::exit(1);
    }
}

/// `--replace-launcher --parent-pid <pid> [--data-dir <dir>]`: the staged copy of a launcher
/// update (`selfupdate::replace`).
fn run_replace_launcher(args: &[OsString]) -> i32 {
    let parsed = selfupdate::parse_replace(args);
    let paths = match &parsed {
        Ok(selfupdate::ReplaceArgs {
            data_dir: Some(dir),
            ..
        }) => AppPaths::with_data_dir(dir),
        _ => AppPaths::system(),
    };
    log::init(&paths.logs_dir());
    install_panic_hook(&paths);
    match parsed {
        Ok(args) => {
            let running = std::env::current_exe().unwrap_or_default();
            selfupdate::replace(&args, &paths, &running, &selfupdate::SystemReplace)
        }
        Err(error) => {
            log::warning(
                selfupdate::AREA,
                &format!("Invalid launcher replacement arguments: {error}"),
            );
            1
        }
    }
}

#[cfg(windows)]
fn run_uninstall(args: &[OsString]) -> i32 {
    uninstall::run(args)
}

#[cfg(not(windows))]
fn run_uninstall(_args: &[OsString]) -> i32 {
    eprintln!("--uninstall is only available on Windows");
    1
}

/// `--apply-update`, `--apply-initial-game-setup`, `--recover-update`, `--install-runtime`,
/// `--apply-jobs` or `--serve-jobs`.
fn run_helper(args: &[OsString], dll_search: std::io::Result<bool>) -> i32 {
    let command = helper::parse(args);
    let data_dir = match &command {
        Ok(
            helper::HelperCommand::Apply { data_dir, .. }
            | helper::HelperCommand::InstallRuntime { data_dir, .. }
            | helper::HelperCommand::Recover { data_dir, .. }
            | helper::HelperCommand::ApplyJobs { data_dir, .. }
            | helper::HelperCommand::ServeJobs { data_dir, .. },
        ) => data_dir.clone(),
        Err(_) => None,
    };
    let paths = data_dir
        .as_deref()
        .map_or_else(AppPaths::system, AppPaths::with_data_dir);
    log::init(&paths.logs_dir());
    install_panic_hook(&paths);
    log::info(updater::AREA, "Starting the update helper");
    match dll_search {
        Ok(true) => {}
        Ok(false) => log::warning(
            updater::AREA,
            "DLL search not restricted: SetDefaultDllDirectories is missing (Windows 7 without KB2533623)",
        ),
        Err(error) => log::warning(
            updater::AREA,
            &format!("DLL search not restricted: {error}"),
        ),
    }
    match command {
        Ok(command) => helper::execute(command, &helper::SystemHelper::new()),
        Err(error) => {
            log::error(updater::AREA, "Invalid update helper arguments", &error);
            report_startup_error(&format!("The update could not be completed\n\n{error}"));
            helper::EXIT_FAILED
        }
    }
}

/// What the start-up role is decided from, for the way this system installs the launcher.
fn start_facts(paths: &AppPaths, running: &Path) -> role::Facts {
    role::facts(
        paths,
        running,
        &uninstall::RegistryEntry,
        profile::Active::LAUNCHER_INSTALL,
    )
}

/// Keeps the launcher's app menu entry, which gives a Linux window its icon and name. The menu
/// lists it once setup is completed, and a setup closed before that leaves none.
fn update_desktop_entry(paths: &AppPaths, running: &Path, closing: bool) {
    // A `--data-dir` sandbox never touches the real machine.
    if paths.override_root().is_some() {
        return;
    }
    let entry = profile::Active::desktop_entry();
    let completed = app_state::setup_completed(paths);
    let result = if closing && !completed {
        entry.remove()
    } else {
        entry.write(running, completed)
    };
    if let Err(error) = result {
        log::error("Startup", "Could not update the app menu entry", &error);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let cli = parse_cli(args.clone())?;
    let paths = match &cli.data_dir {
        Some(dir) => AppPaths::with_data_dir(dir),
        None => AppPaths::system(),
    };
    // Nothing lands in LocalAppData before the player confirms Install: the log stays in memory
    // and the instance record waits until `confirm_local_data`. The one exception is the app menu
    // entry, which Linux keeps below the same folder and `update_desktop_entry` writes at once.
    install_panic_hook(&paths);
    // What an older launcher or its helper left at the top of the data root is read from `run\`.
    paths.move_run_files();
    // One launcher at a time per data root: a second start brings the running launcher's window
    // to the front and exits (`single_instance`, which also explains the hand-offs).
    let running = std::env::current_exe().unwrap_or_default();
    if single_instance::claim(&paths) == single_instance::Claim::Running {
        // `--play` and the other options still reach the running launcher (`start_request`).
        if start_request::forwards(&cli) {
            match start_request::write(&paths.start_request(), &args, SystemTime::now()) {
                Ok(()) => log::info(
                    "Startup",
                    "Left this start's options for the running launcher",
                ),
                Err(error) => log::error(
                    "Startup",
                    "Could not pass the options on to the running launcher",
                    &error,
                ),
            }
        }
        if role::decide(&start_facts(&paths, &running)) == role::Role::SameBuild {
            show_same_build_notice();
        }
        return Ok(());
    }
    // The replaced exe and the staged copy of the last launcher update.
    // An interrupted replacement's `.old` is put back first.
    selfupdate::clean_up(&paths);
    // Every start ends in the one installed copy (`role`). A
    // `--data-dir` sandbox never reads the real uninstall entry.
    let facts = start_facts(&paths, &running);
    // An installed launcher logs to its file at once, also when this copy hands over and exits.
    if facts.installed {
        log::init(&paths.logs_dir());
    }
    let mut role = role::decide(&facts);
    log::info("Startup", &format!("Start-up role: {role:?}"));
    let layer = genonline_launcher::game::compat_flags::launcher_compat_layer();
    if !layer.is_empty() {
        log::warning(
            "Startup",
            &format!(
                "The launcher runs in a compatibility mode ({})",
                layer.join(", ")
            ),
        );
    }
    if role == role::Role::SameBuild {
        show_same_build_notice();
    }
    if role == role::Role::OtherBuild {
        match ask_other_build() {
            Some(chosen) => role = chosen,
            None => return Ok(()),
        }
        log::info("Startup", &format!("The player chose: {role:?}"));
    }
    let installed = match role::act(
        role,
        &paths,
        &running,
        &args,
        &unelevated::SystemPlatform,
        &single_instance::release,
    ) {
        role::Next::Exit => return Ok(()),
        role::Next::Run { installed } => {
            // A hand-off that failed released the claim: this launcher runs after all.
            single_instance::reclaim();
            installed
        }
    };
    let confirmed = installed || app_state::setup_completed(&paths);
    if confirmed {
        confirm_local_data(&paths);
    }
    // Once installed: retire the previous launcher (its folder, shortcuts and uninstall entry) and
    // carry its Documents launcher.json over to LocalAppData. While setup runs both wait for
    // Install. A `--data-dir` sandbox never touches the real machine.
    // In the background: it must not delay the window.
    if installed {
        app_state::startup_retirement(&paths, || {
            if paths.override_root().is_none() {
                std::thread::spawn(legacy::retire_user_installs);
            }
        });
    }
    let updater = UpdaterSettings::load_validated().map_err(|e| e.to_string())?;
    let mut session = app_state::initial_session(&paths, &updater, installed);
    session.shortcut_places = has_shortcut_places(&paths);
    session.eac_service = has_eac_service();
    if session.stage == Stage::Welcome && !app_state::setup_completed(&paths) {
        check_old_install(&mut session, &paths, &updater);
    }
    if let Some(game) = cli.game {
        session.game = game;
    }
    log::info("Startup", &format!("Starting in {:?}", session.stage));

    window_ui::apply_ui_scale();
    window_ui::restore_place(paths.launcher_json());
    select_software_renderer()?;
    // Before the window opens, so the desktop finds the entry for it.
    update_desktop_entry(&paths, &running, false);
    let ui = App::new().map_err(|e| e.to_string())?;
    let (zero_hour_art, generals_art) = pick_backgrounds(clock_seed());
    ui.set_zero_hour_art(zero_hour_art);
    ui.set_generals_art(generals_art);
    session.language.select_for_slint();
    install_fps_probe(&ui);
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
    let test_stats = match StatsClient::for_test(&updater) {
        Some(Ok(client)) => Some(Arc::new(client)),
        Some(Err(error)) => {
            log::error("Network", "Could not create the HTTP client", &error);
            None
        }
        None => None,
    };
    let updates = create_update_client(&paths, &updater).map(Arc::new);
    let locations = EacLocations::system(paths.local_root());
    let mut eac = EacService::new(
        Arc::new(SystemEacRunner),
        locations.clone(),
        paths.pending_restart(),
        updater.easy_anticheat.product_id.clone(),
    )
    // An elevated setup that is not the installed service runs from a staging folder here,
    // never from the game folder.
    .with_staging_root(paths.temp_root());
    if let Some(client) = updates.clone() {
        // Spec 4.7: an install without a setup downloads it first (runs on a blocking worker).
        let (handle, settings, target) = (
            runtime.handle().clone(),
            updater.clone(),
            locations.cached_installer.clone(),
        );
        eac = eac.with_setup_download(Arc::new(move || {
            handle
                .block_on(prepare::download_eac_setup(
                    &client,
                    &settings,
                    &target,
                    &std::env::temp_dir(),
                    &|_| {},
                    &Cancel::new(),
                ))
                .map_err(|e| e.to_string())
        }));
    }
    let eac = Arc::new(eac);
    // The previous helper's report, staging folders of earlier tasks and the old Updates folder.
    let last_result = result::take_pending(paths.local_root());
    if let Some(report) = &last_result {
        let outcome = if report.ok { "installed" } else { "failed" };
        let line = if report.runtime_only || report.version.is_empty() {
            format!("Last runtime install: {outcome}")
        } else {
            format!("Last update {}: {outcome}", report.version)
        };
        log::info(updater::AREA, &line);
    }
    let (temp_root, local_root) = (paths.temp_root(), paths.local_root().to_path_buf());
    runtime.spawn_blocking(move || {
        prepare::cleanup_stale(&temp_root);
        prepare::remove_old_updates(&local_root);
    });
    let self_update = selfupdate_ui::SelfUpdateState::new(&paths, &updater);
    let table: Arc<dyn ProcessTable> = Arc::new(SystemProcessTable);
    let patch = Arc::new(PatchDetector::new(&updater, paths.community_patch_cache()));
    let start_in_launcher = session.stage == Stage::Launcher;
    let state: State = Rc::new(RefCell::new(Shared {
        paths,
        updater,
        session,
        game_args: cli.game_args,
        start_channel: cli.channel,
        launcher: None,
        monitor: Arc::new(GameMonitor::new(table.clone())),
        table,
        runtime: runtime.handle().clone(),
        stats,
        test_stats,
        eac,
        page: MainPage::default(),
        options: options_ui::OptionsState::new(patch),
        prefs: prefs_ui::PrefsState::new(),
        home: None,
        home_error: None,
        live_release: None,
        feed_notes: Vec::new(),
        feed_language: Default::default(),
        eac_status: None,
        eac_busy: false,
        eac_message: None,
        runtime_status: None,
        runtime_message: None,
        poll_in_flight: Arc::new(AtomicBool::new(false)),
        timers: Vec::new(),
        updates,
        update_cancel: None,
        last_result,
        auto_launch: cli.play && start_in_launcher,
        ask_offline: cli.play,
        compat_then_play: false,
        patch_fetching: false,
        open_watch: launch::OpenStateWatch::default(),
        starting: None,
        stop_asked: None,
        stopped: None,
        other_running: None,
        generals_note: None,
        self_update,
        install_plan: None,
        install: None,
        install_cancel: None,
        install_finished: None,
        install_error: String::new(),
        game_install: None,
        client_update: ClientUpdateCheck::default(),
        play_after_install: false,
        auto_skip: None,
        client_move: None,
        steam: None,
    }));
    refresh(&ui, &state.borrow());
    if start_in_launcher {
        enter_launcher(&ui, &state);
    }
    let (weak, shared) = (ui.as_weak(), state.clone());
    let (drop_weak, drop_shared) = (ui.as_weak(), state.clone());
    let (task_shared, stopping_shared, stop_shared) = (state.clone(), state.clone(), state.clone());
    window_ui::wire(
        &ui,
        move || {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.get_stage() == LAUNCHER_STAGE) {
                reconcile_now(&ui, &shared, reconcile::Trigger::WindowFocused);
                recheck_client_update(&ui, &shared);
            }
        },
        // The Add-ons page takes mods, every other page replays and maps.
        move |drop| {
            drop_weak.upgrade().is_some_and(|ui| {
                if ui.get_launcher_view() == workbench_ui::ADDONS_VIEW {
                    workbench_ui::file_drop(&ui, &drop_shared, drop)
                } else {
                    library_ui::file_drop(&ui, &drop_shared, drop)
                }
            })
        },
        move || {
            let s = task_shared.borrow();
            running_tasks(s.game_install.as_ref(), s.client_move.as_ref())
        },
        move || {
            let s = stopping_shared.borrow();
            s.update_cancel.is_some() || s.install_cancel.is_some()
        },
        move || record_running_tasks(&stop_shared.borrow()),
    );
    wire_setup(&ui, &state);
    steam_ui::wire_steam(&ui, &state);
    wire_launcher(&ui, &state);
    options_ui::wire(&ui, &state);
    options_ui::wire_components(&ui, &state);
    library_ui::wire(&ui, &state);
    prefs_ui::wire(&ui, &state);
    prefs_ui::wire_reconcile(&ui, &state);
    let result = ui.run().map_err(|e| e.to_string());
    update_desktop_entry(&state.borrow().paths, &running, true);
    // Do not wait for a slow request or setup check on exit.
    runtime.shutdown_background();
    result
}
