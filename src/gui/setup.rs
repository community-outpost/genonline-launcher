//! The setup stages and the client install.

use super::{
    anticheat::{apply_eac, enter_anticheat_stage, preselect_anticheat, spawn_eac_inspect},
    folders::{change_folder, use_detected_folder},
    home::{apply_home_view, apply_install, apply_page, refresh, setup_game},
    launcher::{
        enter_game_stage, enter_launcher, rerun_client_plugins, spawn_fix_check,
        spawn_home_refresh, spawn_notes_feed,
    },
    options_ui, prefs_ui,
    shared::{GameInstall, Shared, State, set_text},
};
use genonline_launcher::{
    Language, Session, Stage,
    delivery::{self, ContentKeys, DeliveryError, HttpBucket},
    game::{
        detect::{self, SystemSources},
        launch, layout, legacy, patch_pack,
        paths::AppPaths,
        versions,
    },
    launcher::{app_state, install, role, single_instance},
    platform::{log, shortcut, unelevated, vcruntime},
    settings::{config::UpdaterSettings, json::Channel},
    text,
    ui::*,
    updater::{Cancel, UpdateError, diskspace::SystemFreeSpace, helper::RunasElevator, selfupdate},
};
use slint::{ComponentHandle, SharedString};
use std::sync::Arc;

/// Gets the game of the rail ready: installs its new client from the bucket into its game folder
/// in the data folder, which needs no administrator rights, then the community patch the profile
/// loads when it is not in place. The legacy client keeps its own pipeline in the retail folder.
/// Install, Update and Repair all run it, and the install verifies the files in place, so only
/// what is missing or damaged is downloaded.
pub(super) fn spawn_game_install(ui: &App, state: &State) {
    let target = state
        .borrow()
        .launcher
        .as_ref()
        .map(|launcher| (launcher.game, launcher.delivery_channel()));
    if let Some((game, channel)) = target {
        spawn_client_install(ui, state, game, channel);
    }
}

/// Installs the release of `channel` of the new client of `game`, and for the rail's game and
/// channel the community patch the active profile loads.
pub(super) fn spawn_client_install(
    ui: &App,
    state: &State,
    game: app_state::Game,
    channel: Channel,
) {
    let cancel = Cancel::new();
    let (folder, retail, state_path, keys, bases, runtime, patch, cache) = {
        let mut s = state.borrow_mut();
        let Some(launcher) = s.launcher.as_ref() else {
            return;
        };
        if s.client_move.is_some()
            || s.game_install
                .as_ref()
                .is_some_and(|install| install.running)
        {
            return;
        }
        let retail = launcher.retail_dir_of(game).to_path_buf();
        let folder = layout::game_folder(&s.paths, game, layout::Location::AppData, &retail);
        let state_path = layout::install_state_file(&s.paths, game);
        let (keys, bases) = (
            s.updater.delivery.content_keys.clone(),
            s.updater.delivery.base_urls.clone(),
        );
        let running = launch::is_game_running(s.table.as_ref());
        let runtime = s.runtime.clone();
        // The patch pack goes into the game folder this install writes, which may not hold a
        // client yet.
        let patch = (launcher.community_patch_wanted()
            && (launcher.game, launcher.delivery_channel()) == (game, channel))
            .then(|| launcher.community_patch_request_at(&s.paths, &s.updater, folder.clone()))
            .flatten();
        let cache = s.paths.community_patch_cache();
        s.game_install = Some(GameInstall {
            game,
            running: !running,
            done: 0,
            total: 0,
            cancel: cancel.clone(),
            failure: running.then(|| UpdateError::GameRunning.to_string()),
        });
        if running {
            apply_home_view(ui, &s);
            return;
        }
        (
            folder, retail, state_path, keys, bases, runtime, patch, cache,
        )
    };
    apply_home_view(ui, &state.borrow());
    let (sender, mut receiver) = tokio::sync::watch::channel((0u64, 0u64));
    let task = runtime.spawn_blocking(move || {
        let keys = ContentKeys::parse(&keys)?;
        let bucket = HttpBucket::new(&bases)?;
        // Sequences count within one channel, so the floor is the channel's own.
        let mut install_state = versions::State::read(&state_path);
        // The anti-cheat catalog of the version covers the retail Miles and Bink files, so the
        // install writes them into the version folder first.
        let installed = delivery::install(
            &bucket,
            &keys,
            game,
            channel,
            &delivery::Target {
                root: &folder,
                floor: install_state.floor(channel),
                retail: Some(&retail),
                inside_retail: false,
                space: &SystemFreeSpace,
            },
            &cancel,
            &|done, total| {
                let _ = sender.send((done, total));
            },
        )?;
        install_state.set(
            channel,
            delivery::format::Marker {
                release: installed.release.clone(),
                sequence: installed.sequence,
            },
        );
        install_state.write(&state_path)?;
        // The channel folder is pointed at the new version. An interruption here is finished from
        // the kept versions at the next start.
        versions::point_channel(&folder, game, channel, &installed.version)
            .map_err(|error| DeliveryError::Io(std::io::Error::other(error.to_string())))?;
        match versions::prune(&folder, game, &install_state) {
            Ok(removed) if !removed.is_empty() => log::info(
                "Delivery",
                &format!("Removed the versions {}", removed.join(", ")),
            ),
            Ok(_) => {}
            Err(error) => log::warning("Delivery", &format!("Could not prune versions: {error}")),
        }
        // The patch is part of a ready game. Its failure leaves the client installed.
        let patch_failure = patch
            .filter(|request| !patch_pack::ready(request))
            .and_then(|request| {
                log::info(
                    "Community patch",
                    "Installing the community patch with the client",
                );
                patch_pack::install_from_feed(&bucket, &keys, channel, &request, &cache, &cancel)
                    .err()
            })
            .filter(|_| !cancel.is_cancelled());
        Ok((installed, patch_failure))
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        while receiver.changed().await.is_ok() {
            let (done, total) = *receiver.borrow_and_update();
            let Some(ui) = weak.upgrade() else { return };
            if let Some(install) = shared.borrow_mut().game_install.as_mut() {
                (install.done, install.total) = (done, total);
            }
            apply_home_view(&ui, &shared.borrow());
        }
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        let Some(ui) = weak.upgrade() else { return };
        let installed_ok = matches!(outcome, Ok(Ok(_)));
        let cancelled = matches!(outcome, Ok(Err(DeliveryError::Cancelled)));
        let language = state.borrow().session.language;
        let (failure, patch_failure) = match outcome {
            Ok(Ok((installed, patch_failure))) => {
                log::info(
                    "Delivery",
                    &format!(
                        "Installed release {} ({} files written, {} copied)",
                        installed.release, installed.written, installed.copied
                    ),
                );
                let patch_failure = patch_failure.map(|why| {
                    log::warning(
                        "Community patch",
                        &format!("The patch was not installed with the client: {why}"),
                    );
                    text::HomeError::patch_install_failed(&why, language)
                });
                (None, patch_failure)
            }
            Ok(Err(DeliveryError::Cancelled)) => (None, None),
            Ok(Err(error)) => {
                log::warning("Delivery", &format!("Install failed: {error}"));
                (Some(text::delivery_error_text(&error, language)), None)
            }
            Err(error) => {
                log::warning("Delivery", &format!("The install task failed: {error}"));
                (Some(error.to_string()), None)
            }
        };
        // A repair reports the patch like any other part it could not fix.
        let repair_failure = failure.clone().or_else(|| {
            patch_failure
                .as_ref()
                .map(|error| format!("{}: {}", error.title, error.body))
        });
        {
            let mut guard = state.borrow_mut();
            let s = &mut *guard;
            // A ready game clears what the last start or install reported, and a patch that
            // could not be installed says so on the home line. Play's own patch fetch keeps its
            // line.
            if installed_ok && !s.patch_fetching {
                s.home_error = patch_failure;
            }
            if cancelled {
                s.auto_skip = s
                    .client_update
                    .get(game, channel)
                    .map(|latest| latest.release.clone());
            }
            s.client_update.clear();
            s.game_install = failure.clone().map(|failure| GameInstall {
                game,
                running: false,
                done: 0,
                total: 0,
                cancel: Cancel::new(),
                failure: Some(failure),
            });
        }
        rerun_client_plugins(&ui, &state, false);
        spawn_home_refresh(&ui, &state);
        spawn_eac_inspect(&ui, &state);
        apply_home_view(&ui, &state.borrow());
        // The plugins the player chose follow the new release before its game starts.
        let play = std::mem::take(&mut state.borrow_mut().play_after_install) && installed_ok;
        if installed_ok {
            super::workbench_ui::spawn_sync(&ui, &state, play);
        }
        options_ui::continue_repair(
            &ui,
            &state,
            repair_failure.filter(|_| !cancelled),
            cancelled,
        );
    });
}

/// The old launchers' folders and uninstall entries: the sandbox's stand-ins (and no registry)
/// under `--data-dir`, which never reads or changes the real machine's.
pub(super) fn legacy_machine(
    paths: &AppPaths,
) -> (shortcut::Folders, Box<dyn legacy::Registry + Send + Sync>) {
    match paths.override_root() {
        Some(root) => (
            shortcut::Folders::sandbox(root),
            Box::new(legacy::NoRegistry),
        ),
        None => (
            shortcut::Folders::system(),
            Box::new(legacy::SystemRegistry),
        ),
    }
}

/// First run: an old Generals Online install turns onboarding into the upgrade (Welcome ›
/// Upgrade). The detected Zero Hour folders are looked at for the old
/// launcher's files (read-only). A sandbox looks only at its own saved folder. The old launcher's
/// anti-cheat choice (settings.json) carries over.
pub(crate) fn check_old_install(
    session: &mut Session,
    paths: &AppPaths,
    updater: &UpdaterSettings,
) {
    let (folders, registry) = legacy_machine(paths);
    let candidates = if paths.override_root().is_some() {
        Vec::new()
    } else {
        let store = paths.install_store();
        let sources = SystemSources {
            store: store.as_ref(),
        };
        let info = &updater.installation_discovery;
        detect::find_candidates(&sources, &info.validation_file, &info.steam_game_directory)
    };
    session.check_old_install(&folders, registry.as_ref(), &candidates);
    if session.upgrade {
        preselect_anticheat(session, paths);
    }
}

/// The setup state the UI keeps in its own properties (typed folder, checkboxes, the anti-cheat
/// card, the Ready step's switches), read back before the session acts on it.
pub(super) fn read_setup_ui(ui: &App, session: &mut Session) {
    session.set_game_directory(&ui.get_game_path());
    if session.stage == Stage::Agreement {
        session.agreement_accepted = ui.get_agreement_accepted();
    }
    if session.stage == Stage::AntiCheat {
        // -1: nothing picked yet.
        if ui.get_setup_anticheat() >= 0 {
            session.set_anticheat(app_state::AntiCheat::from_index(ui.get_setup_anticheat()));
        }
        session.eos_p2p = ui.get_setup_eos_p2p();
    }
    if session.stage == Stage::Ready {
        session.ready.desktop_shortcut = ui.get_desktop_shortcut();
        session.ready.start_menu_shortcut = ui.get_start_menu_shortcut();
        session.ready.send_crash_reports = ui.get_send_crash_reports();
    }
}

/// The Ready step: whether the Visual C++ runtime is already installed, and whether the client's
/// Windows Firewall rules exist. It makes a few registry reads and `netsh` queries and is read-only.
/// A `--data-dir` sandbox never changes the firewall, so it never lists the rules.
pub(super) fn enter_ready_stage(shared: &mut Shared) {
    let status = vcruntime::detect_system(&shared.updater.game_runtime.minimum_version);
    shared.session.runtime_installed = !status.needs_install();
    shared.session.firewall_ready = shared.paths.override_root().is_some()
        || firewall_rules_exist(&genonline_launcher::platform::firewall::Netsh);
}

/// Every game and channel has its rule: setup adds all of them at once, so one missing lists the line.
fn firewall_rules_exist(firewall: &dyn genonline_launcher::platform::firewall::Firewall) -> bool {
    use genonline_launcher::{game::detect::Game, platform::firewall, settings::json::Channel};
    [Game::ZeroHour, Game::Generals]
        .into_iter()
        .flat_map(|game| [Channel::Live, Channel::Test].map(|channel| (game, channel)))
        .all(|(game, channel)| firewall.has_rule(&firewall::rule_name(game, channel)))
}

pub(crate) fn show_same_build_notice() {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("Generals Online")
        .set_description(
            "Your launcher is already up to date. The installed launcher will open now.",
        )
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// The installed launcher has this version but is another build of it (a rebuilt or repaired
/// copy): asks whether to open the installed one or replace it with this one. `None`: Cancel.
pub(crate) fn ask_other_build() -> Option<role::Role> {
    let version = selfupdate::running_version();
    let answer = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("Generals Online")
        .set_description(format!(
            "Generals Online is already installed. This copy is a different build of the same \
             version ({version}).\n\nReplace the installed launcher with this one, or open the \
             installed one?"
        ))
        .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
            "Replace".into(),
            "Open installed".into(),
            "Cancel".into(),
        ))
        .show();
    match answer {
        rfd::MessageDialogResult::Custom(choice) if choice == "Replace" => {
            Some(role::Role::ReplaceInstalled)
        }
        rfd::MessageDialogResult::Custom(choice) if choice == "Open installed" => {
            Some(role::Role::StartInstalled)
        }
        _ => None,
    }
}

pub(super) const BACKGROUNDS: u64 = 3;

/// A different number at every start: the clock in nanoseconds mixed with the process id.
pub(crate) fn clock_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);
    nanos ^ (u64::from(std::process::id()) << 17)
}

/// The background picture of Zero Hour and of Generals for this start: any of the three, and never
/// the same one for both games.
pub(crate) fn pick_backgrounds(seed: u64) -> (i32, i32) {
    // A splitmix step, so near seeds give unrelated numbers.
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let zero_hour = z % BACKGROUNDS;
    let generals = (zero_hour + 1 + (z / BACKGROUNDS) % (BACKGROUNDS - 1)) % BACKGROUNDS;
    (zero_hour as i32, generals as i32)
}

/// Switches the UI language everywhere at once: the Slint `@tr` texts, the texts the Rust side
/// pushed into properties and, in the launcher, the home, Options and Troubleshooting. The choice
/// is saved right away once the launcher is running (setup saves it with "Finish setup").
pub(super) fn change_language(ui: &App, state: &State, language: Language) {
    language.select_for_slint();
    let launcher = {
        let mut s = state.borrow_mut();
        if s.session.stage != Stage::Launcher {
            read_setup_ui(ui, &mut s.session);
        }
        s.session.language = language;
        ui.set_play_text(set_text(text::play_label(language)));
        ui.set_error_message(SharedString::default());
        refresh(ui, &s);
        let launcher = s.session.stage == Stage::Launcher && s.launcher.is_some();
        if launcher {
            apply_page(ui, &s);
            apply_eac(ui, &s);
            options_ui::apply_content(ui, &s);
            options_ui::apply_diagnostics(ui, &s);
            prefs_ui::language_changed(ui, &s);
            if let Err(error) =
                app_state::save_ui_state(&s.paths.ui_state(), language, s.session.game)
            {
                log::error("Language", "Could not save the language", &error);
            }
        }
        launcher
    };
    if launcher {
        // The pills, facts and the anti-cheat text come from the home data, so it is read again.
        spawn_home_refresh(ui, state);
        // The standard playset's name is translated.
        super::workbench_ui::show_playset(ui, state);
        spawn_notes_feed(ui, state);
    }
}

pub(crate) fn wire_setup(ui: &App, state: &State) {
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_advance(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        read_setup_ui(&ui, &mut s.session);
        let language = s.session.language;
        let from = s.session.stage;
        let mut check_fixes = false;
        match s.session.advance() {
            Ok(()) => {
                ui.set_error_message(SharedString::default());
                match s.session.stage {
                    Stage::Game => enter_game_stage(&mut s),
                    Stage::AntiCheat => {
                        enter_anticheat_stage(&mut s);
                        check_fixes = from == Stage::Game;
                    }
                    Stage::Ready => enter_ready_stage(&mut s),
                    _ => {}
                }
            }
            Err(e) => ui.set_error_message(set_text(text::validation_text(e, language))),
        }
        refresh(&ui, &s);
        drop(s);
        if check_fixes {
            spawn_fix_check(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_go_back(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        read_setup_ui(&ui, &mut s.session);
        s.session.back();
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_language_changed(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        change_language(&ui, &shared, Language::from_index(index));
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Folders>().on_change(move |kind| {
        let Some(ui) = weak.upgrade() else { return };
        change_folder(&ui, &shared, kind.as_str());
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Folders>().on_use_detected(move |kind| {
        let Some(ui) = weak.upgrade() else { return };
        use_detected_folder(&ui, &shared, kind.as_str());
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_browse_game(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(game) = setup_game(index) else {
            return;
        };
        let (language, current) = {
            let s = shared.borrow();
            (s.session.language, s.session.folder(game))
        };
        let mut dialog = rfd::FileDialog::new().set_title(text::locate_title(game, language));
        if let Some(current) = current.filter(|folder| folder.is_dir()) {
            dialog = dialog.set_directory(current);
        }
        let Some(picked) = dialog.pick_folder() else {
            return;
        };
        let mut s = shared.borrow_mut();
        match s.session.pick_folder(game, &picked.to_string_lossy()) {
            Ok(()) => ui.set_error_message(SharedString::default()),
            Err(e) => ui.set_error_message(set_text(text::validation_text(e, language))),
        }
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_game_toggled(move |index, on| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(game) = setup_game(index) else {
            return;
        };
        let mut s = shared.borrow_mut();
        s.session.set_game_on(game, on);
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_use_found_game(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(game) = setup_game(index) else {
            return;
        };
        let mut s = shared.borrow_mut();
        s.session.use_found_folder(game);
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    // Install (the callback keeps its early name `create-profile`): the Installing screen,
    // one administrator prompt when a line needs it, then the save (`install::run`).
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_create_profile(move || {
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = shared.borrow_mut();
            read_setup_ui(&ui, &mut s.session);
            let language = s.session.language;
            match install::Plan::from_session(&s.session) {
                Ok(plan) => s.install_plan = Some(plan),
                Err(e) => {
                    ui.set_error_message(set_text(text::validation_text(e, language)));
                    return;
                }
            }
            // The acceptance is recorded as Install starts: what was accepted, and when.
            confirm_local_data(&s.paths);
            if let Err(error) = app_state::record_agreement(&s.paths.launcher_json()) {
                log::error("Setup", "Could not record the agreement", &error);
            }
        }
        start_install(&ui, &shared);
    });

    // The failed-install screen: Try again runs the same plan again with the same single prompt.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_retry_install(move || {
        if let Some(ui) = weak.upgrade() {
            start_install(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_cancel_install(move || {
        let Some(ui) = weak.upgrade() else { return };
        let s = shared.borrow();
        if let Some(cancel) = &s.install_cancel {
            log::info("Setup", "Cancel requested; stopping after the current item");
            cancel.cancel();
        }
        apply_install(&ui, &s);
    });

    // Finished: "Open Generals Online" opens the launcher home on the game setup chose.
    let (weak, shared) = (ui.as_weak(), state.clone());
    // A downloaded copy that ran setup starts the installed copy instead and closes.
    ui.on_open_launcher(move || {
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = shared.borrow_mut();
            if s.install_finished.is_none() {
                return;
            }
            // The installed copy becomes the launcher of this data root (`single_instance`):
            // the claim is released before it starts and taken again when it does not.
            single_instance::release();
            let opening = match std::env::current_exe() {
                Ok(exe) => install::open_installed(&s.paths, &exe, &unelevated::SystemPlatform),
                Err(error) => {
                    log::error("Setup", "The launcher's own path is unknown", &error);
                    install::Opening::InProcess
                }
            };
            if opening == install::Opening::InProcess {
                single_instance::reclaim();
            }
            if opening == install::Opening::Started {
                s.install_finished = None;
                let _ = ui.hide();
                let _ = slint::quit_event_loop();
                return;
            }
            let Some(finished) = s.install_finished.take() else {
                return;
            };
            s.session
                .open_launcher(finished.start_game, finished.zero_hour.as_deref());
            s.install_plan = None;
            s.install = None;
            ui.set_error_message(SharedString::default());
        }
        enter_launcher(&ui, &shared);
        refresh(&ui, &shared.borrow());
    });
}

/// Runs the install plan on a blocking worker and follows it on the Installing screen.
pub(super) fn start_install(ui: &App, state: &State) {
    let cancel = Cancel::new();
    let (plan, paths, updater, system, runtime) = {
        let mut s = state.borrow_mut();
        let Some(plan) = s.install_plan.clone() else {
            return;
        };
        let current_exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                log::error("Setup", "The launcher's own path is unknown", &error);
                ui.set_error_message(set_text(text::save_failed_text(&error, s.session.language)));
                return;
            }
        };
        // A `--data-dir` sandbox never writes the real desktop or Start menu.
        let (legacy_folders, legacy_registry) = legacy_machine(&s.paths);
        let shortcuts: Box<dyn shortcut::ShortcutWriter> = match s.paths.override_root() {
            Some(root) => Box::new(shortcut::SystemShortcuts::sandbox(root)),
            None => Box::new(shortcut::SystemShortcuts::user()),
        };
        let system = install::SystemInstall {
            paths: s.paths.clone(),
            settings: s.updater.clone(),
            updates: s.updates.clone(),
            runtime: s.runtime.clone(),
            elevator: Arc::new(RunasElevator),
            current_exe,
            shortcuts,
            uninstall_entry: genonline_launcher::launcher::uninstall::entry_store(&s.paths),
            legacy_folders,
            legacy_registry,
        };
        s.install = Some(install::Tracker::new(&plan));
        s.install_cancel = Some(cancel.clone());
        s.install_finished = None;
        s.install_error.clear();
        s.session.stage = Stage::Installing;
        ui.set_error_message(SharedString::default());
        refresh(ui, &s);
        (
            plan,
            s.paths.clone(),
            s.updater.clone(),
            system,
            s.runtime.clone(),
        )
    };
    log::info("Setup", "Install started");
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<install::Event>();
    let task = runtime.spawn_blocking(move || {
        install::run(&plan, &paths, &updater, &system, &cancel, &|event| {
            let _ = sender.send(event);
        })
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        while let Some(event) = receiver.recv().await {
            let Some(ui) = weak.upgrade() else { return };
            let mut s = shared.borrow_mut();
            if let Some(tracker) = &mut s.install {
                tracker.apply(event);
            }
            if s.session.stage == Stage::Installing {
                refresh(&ui, &s);
            }
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.install_cancel = None;
        let language = s.session.language;
        match outcome {
            Ok(install::Outcome::Finished(finished)) => {
                s.install_finished = Some(finished);
                s.session.stage = Stage::Finished;
            }
            Ok(install::Outcome::Declined) => {
                s.install_error.clear();
                s.session.stage = Stage::Declined;
            }
            Ok(install::Outcome::Failed { line, message }) => {
                let step = s
                    .install_plan
                    .as_ref()
                    .and_then(|plan| plan.steps.get(line))
                    .copied();
                let item = step
                    .map(|step| text::ready_line(step, None, language).0)
                    .unwrap_or_default();
                s.install_error = format!(
                    "{}
{}",
                    text::install_failure(&item, &message, language),
                    text::install_next_action(step.map(|step| step.item), language)
                );
                s.session.stage = Stage::Declined;
            }
            Ok(install::Outcome::Cancelled { .. }) => {
                log::info("Setup", "Install cancelled");
                s.session.stage = Stage::Ready;
            }
            Err(error) => {
                log::warning("Setup", &format!("The install task failed: {error}"));
                s.install_error = format!(
                    "{}
{}",
                    text::install_failure("", &error.to_string(), language),
                    text::install_next_action(None, language)
                );
                s.session.stage = Stage::Declined;
            }
        }
        refresh(&ui, &s);
    });
}

/// The launcher may write to LocalAppData from now on (the player confirmed Install, or it is
/// installed): the session log goes to its file and the instance record is written.
pub(crate) fn confirm_local_data(paths: &AppPaths) {
    log::init(&paths.logs_dir());
    single_instance::record();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_games_never_get_the_same_background_and_every_picture_is_used() {
        let mut seen = [[false; 3]; 2];
        for seed in 0..2000u64 {
            let (zero_hour, generals) = pick_backgrounds(seed.wrapping_mul(7_919));
            assert_ne!(zero_hour, generals, "seed {seed}");
            assert!((0..3).contains(&zero_hour) && (0..3).contains(&generals));
            seen[0][zero_hour as usize] = true;
            seen[1][generals as usize] = true;
        }
        assert!(seen.iter().flatten().all(|&used| used));
    }
}
