//! The home page rows, labels and the state shown on them.

use super::{
    anticheat::apply_anticheat_choice,
    folders::apply_folders,
    launcher::launch_open,
    runtime::apply_runtime,
    shared::{Shared, set_text},
    steam_ui::apply_steam,
    tasks::apply_tasks,
};
use genonline_launcher::{
    Language, Session, Stage,
    anticheat::eaclog,
    game::{layout, versions},
    launcher::{
        app_state::{self, Home, LauncherState},
        install::LineState,
        main_page::View,
    },
    text, tr,
    ui::*,
    updater::Cancel,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::time::{Duration, SystemTime};

pub(crate) fn refresh(ui: &App, shared: &Shared) {
    let session = &shared.session;
    ui.set_stage(match session.stage {
        Stage::Welcome => 0,
        Stage::Agreement => 8,
        Stage::Game => 1,
        Stage::AntiCheat => 2,
        Stage::Ready => 3,
        Stage::Launcher => 4,
        Stage::Installing => 5,
        Stage::Finished => 6,
        Stage::Declined => 7,
    });
    ui.set_language(session.language.index());
    ui.set_detected_language(Language::system().index());
    ui.set_launcher_version(set_text(env!("CARGO_PKG_VERSION")));
    ui.set_game(session.game.index());
    ui.global::<Theme>()
        .set_joined_script(session.language.joins_letters());
    ui.global::<Locale>().set_rtl(session.language.is_rtl());
    ui.set_game_path(set_text(session.game_directory.clone()));
    ui.set_setup_anticheat(session.anticheat_index());
    ui.set_setup_eac_service(session.eac_service);
    ui.global::<Diagnostics>()
        .set_eac_service_shown(session.eac_service);
    ui.set_agreement_accepted(session.agreement_accepted);
    ui.set_agreement_text(set_text(app_state::agreement_text()));
    ui.set_setup_eos_p2p(session.eos_p2p);
    ui.set_storage_note(set_text(text::storage_note(
        shared.paths.override_root(),
        session.language,
    )));
    apply_folders(ui, shared);
    let rows: Vec<GameRow> = app_state::SETUP_GAMES
        .iter()
        .map(|&game| game_row(session, game))
        .collect();
    ui.set_games(ModelRc::new(VecModel::from(rows)));
    ui.set_generals_offered(app_state::GENERALS_ENABLED);
    apply_steam(ui, shared);
    // The Installing screen shows the plan's lines with their states, and the Ready step shows the list.
    let steps: Vec<ReadyRow> = match (&shared.install_plan, &shared.install) {
        (Some(plan), Some(tracker)) if session.stage == Stage::Installing => plan
            .steps
            .iter()
            .zip(&tracker.states)
            .map(|(&step, &state)| install_row(session, step, state))
            .collect(),
        _ => session
            .ready_steps()
            .into_iter()
            .map(|step| ready_row(session, step))
            .chain(notice_row(session))
            .collect(),
    };
    ui.set_ready_steps(ModelRc::new(VecModel::from(steps)));
    ui.set_needs_admin(match &shared.install_plan {
        Some(plan) if session.stage == Stage::Declined => plan.needs_admin(),
        _ => session.needs_admin(),
    });
    apply_install(ui, shared);
    ui.set_offer_shortcuts(session.offers_shortcuts());
    ui.set_setup_upgrade(session.upgrade);
    ui.set_desktop_shortcut(session.ready.desktop_shortcut);
    ui.set_start_menu_shortcut(session.ready.start_menu_shortcut);
    ui.set_send_crash_reports(session.ready.send_crash_reports);
}

/// One line of the setup's Ready step.
pub(super) fn ready_row(session: &Session, step: app_state::ReadyStep) -> ReadyRow {
    let folder = match step.item {
        app_state::ReadyItem::Game(game) => session.folder(game),
        _ => None,
    };
    let (name, note, status) = text::ready_line(step, folder.as_deref(), session.language);
    // The game rows need no folder path: the Games step already showed it.
    let note = match step.item {
        app_state::ReadyItem::CommonFixes => {
            text::common_fixes_note(&session.fixes, session.language)
        }
        app_state::ReadyItem::Game(_) => String::new(),
        _ => note,
    };
    ReadyRow {
        name: set_text(name),
        note: set_text(note),
        admin: step.admin,
        status: set_text(status),
        done: step.done,
        state: 0,
    }
}

/// The information line at the end of the Ready list for changed retail archives: not a
/// step (state 7: an alert mark instead of the number), nothing runs for it.
pub(super) fn notice_row(session: &Session) -> Option<ReadyRow> {
    let (name, note) = text::changed_archives_line(session.changed_archives(), session.language)?;
    Some(ReadyRow {
        name: set_text(name),
        note: set_text(note),
        admin: false,
        status: SharedString::default(),
        done: false,
        state: 7,
    })
}

/// One line of the Installing screen: the Ready line with its state.
pub(super) fn install_row(
    session: &Session,
    step: app_state::ReadyStep,
    state: LineState,
) -> ReadyRow {
    let row = ready_row(session, step);
    ReadyRow {
        status: set_text(text::install_status(state, step.done, session.language)),
        done: state == LineState::Done,
        state: match state {
            LineState::Waiting => 1,
            LineState::Working => 2,
            LineState::Done => 3,
            LineState::Failed => 4,
            LineState::Later => 5,
            LineState::Skipped => 6,
        },
        ..row
    }
}

pub(super) fn apply_install(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let (fraction, item, detail) = match (&shared.install_plan, &shared.install) {
        (Some(plan), Some(tracker)) => (
            tracker.fraction,
            tracker
                .current
                .and_then(|index| plan.steps.get(index))
                .map(|&step| text::ready_line(step, None, language).0)
                .unwrap_or_default(),
            tracker
                .detail
                .map(|detail| text::install_detail(detail, language))
                .unwrap_or_default(),
        ),
        _ => (0.0, String::new(), String::new()),
    };
    ui.set_install_fraction(fraction);
    ui.set_install_item(set_text(item));
    ui.set_install_detail(set_text(detail));
    ui.set_install_cancelling(
        shared
            .install_cancel
            .as_ref()
            .is_some_and(Cancel::is_cancelled),
    );
    ui.set_install_error(set_text(shared.install_error.clone()));
    let finished = shared.install_finished.as_ref();
    ui.set_finished_lead(set_text(
        finished
            .map(|f| text::finished_lead(f.start_menu_shortcut, language))
            .unwrap_or_default(),
    ));
    let chips: Vec<SharedString> = finished
        .map(|f| text::finished_chips(f, language))
        .unwrap_or_default()
        .into_iter()
        .map(SharedString::from)
        .collect();
    ui.set_finished_chips(ModelRc::new(VecModel::from(chips)));
    ui.set_finished_restart(finished.is_some_and(|f| f.restart_required));
    ui.set_finished_ini_failed(finished.is_some_and(|f| f.ini_fix_failed));
    let notes: Vec<SharedString> = finished
        .map(|f| text::finished_notes(f, language))
        .unwrap_or_default()
        .into_iter()
        .map(SharedString::from)
        .collect();
    ui.set_finished_notes(ModelRc::new(VecModel::from(notes)));
}

/// One row of the setup's Games step.
pub(super) fn game_row(session: &Session, game: app_state::Game) -> GameRow {
    let setup = session.setup(game);
    let (source, icon) = setup
        .source()
        .map(|source| text::folder_source(source, session.language))
        .unwrap_or_default();
    GameRow {
        found: session.folder(game).is_some(),
        path: set_text(
            session
                .folder(game)
                .map(|folder| folder.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        source: set_text(source),
        source_icon: set_text(icon),
        enabled: !setup.skipped,
        can_use_found: setup.can_use_found(),
    }
}

/// The game of a Games step row in `SETUP_GAMES` order. `None` is returned for any other index.
pub(super) fn setup_game(index: i32) -> Option<app_state::Game> {
    usize::try_from(index)
        .ok()
        .and_then(|i| app_state::SETUP_GAMES.get(i).copied())
        .filter(|&game| app_state::GENERALS_ENABLED || game != app_state::Game::Generals)
}

/// The facts the home read from the game folder: the release now, the status list and
/// the notice (through the page view) from `apply_page`.
pub(super) fn apply_home(ui: &App, shared: &mut Shared, home: Home) {
    if shared
        .launcher
        .as_ref()
        .is_some_and(|launcher| !launcher.use_test_client())
    {
        shared.live_release = home.client_release.clone();
    }
    apply_anticheat_choice(ui, &home);
    if let Some(launcher) = shared.launcher.as_ref() {
        ui.global::<ContentInfo>()
            .set_auto_update(launcher.launcher.auto_update());
    }
    shared.home = Some(home);
    super::launcher::apply_feed_note(ui, shared);
    apply_page(ui, shared);
}

/// A second Stop click within this time ends the game. Later the question is dropped.
pub(super) const STOP_ASKS_FOR: Duration = Duration::from_secs(5);

/// About this long without a game window the Starting line says "Still starting".
pub(super) const SLOW_START: Duration = Duration::from_secs(20);

/// The line under STARTING: the bootstrapper's step when its log says one, "Still starting" past
/// [`SLOW_START`]. The button state never depends on the log.
pub(super) fn starting_step(
    since: SystemTime,
    progress: Option<&eaclog::Progress>,
) -> text::Starting {
    if since.elapsed().unwrap_or_default() >= SLOW_START {
        return text::Starting::Slow;
    }
    match progress {
        Some(eaclog::Progress::Checking) => text::Starting::Checking,
        Some(eaclog::Progress::Loading | eaclog::Progress::Finished { .. }) => {
            text::Starting::Loading
        }
        None => text::Starting::Waiting,
    }
}

/// The release of the selected channel, as the client selector shows it.
pub(super) fn selected_release(shared: &Shared) -> Option<String> {
    let launcher = shared.launcher.as_ref()?;
    let language = shared.session.language;
    if launcher.use_test_client() {
        let marker =
            versions::State::read(&layout::install_state_file(&shared.paths, launcher.game)).test;
        let client = shared
            .home
            .as_ref()
            .and_then(|home| home.client_release.as_deref());
        let (test, _) = text::test_release_label(
            marker.as_ref().map(|marker| marker.release.as_str()),
            client,
            language,
        );
        return Some(test);
    }
    let home = shared.home.as_ref()?;
    Some(live_release_label(shared, home.client_release.as_deref()))
}

/// The Live release as the client selector and the Ready line show it.
pub(super) fn live_release_label(shared: &Shared, release: Option<&str>) -> String {
    text::release_label(release, shared.session.language)
}

/// The home view of the current state: the status list and the one status place (the button,
/// its line and link).
pub(super) fn home_view(shared: &Shared) -> text::HomeView {
    let mut view = home_view_of(shared);
    // The move copies the client folder that an install, a repair or the game writes or reads.
    if shared.client_move.is_some() {
        view.primary_enabled = false;
        if let Some(link) = view.link.as_mut() {
            link.enabled = false;
        }
    }
    view
}

pub(super) fn home_view_of(shared: &Shared) -> text::HomeView {
    let page = shared.page.clone();
    let missing = shared
        .launcher
        .as_ref()
        .filter(|launcher| !launcher.client_installed(&shared.paths))
        .map(|launcher| launcher.game);
    let game = match shared.launcher.as_ref().map(|launcher| launcher.game) {
        Some(app_state::Game::Generals) => "Generals",
        _ => "Zero Hour",
    };
    let test_channel = shared
        .launcher
        .as_ref()
        .is_some_and(LauncherState::use_test_client);
    let release = selected_release(shared);
    let view = text::home_view(
        &page,
        &text::HomeFacts {
            game,
            release: release.as_deref(),
            test_channel,
            starting: shared
                .starting
                .as_ref()
                .map(|(since, progress)| starting_step(*since, progress.as_ref())),
            stop_armed: shared
                .stop_asked
                .is_some_and(|asked| asked.elapsed() < STOP_ASKS_FOR),
            stopped: shared.stopped.map(|at| at.elapsed()),
            other_running: shared.other_running.map(|other| match other {
                app_state::Game::Generals => "Generals",
                app_state::Game::ZeroHour => "Zero Hour",
            }),
            installation: shared.home.as_ref(),
            eac_service: shared.eac_status.as_ref(),
            eac_busy: shared.eac_busy,
            eac_error: shared
                .eac_message
                .as_ref()
                .filter(|(_, is_error)| *is_error)
                .map(|(message, _)| message.as_str()),
            // A launch error of another game does not belong on this one.
            error: if missing.is_some() {
                None
            } else {
                shared.home_error.as_ref()
            },
        },
        shared.session.language,
    );
    let language = shared.session.language;
    let current = shared.launcher.as_ref().map(|launcher| launcher.game);
    let install = shared
        .game_install
        .as_ref()
        .filter(|install| Some(install.game) == current);
    if let Some(install) = install.filter(|install| install.running) {
        if let Some(line) = &install.mod_check {
            return text::checking_mods_view(view, line, install.done, install.total, language);
        }
        return text::installing_view(
            view,
            install.done,
            install.total,
            shared.play_after_install,
            language,
        );
    }
    match missing {
        Some(game) => {
            // Product names, not translated.
            let name = match game {
                app_state::Game::ZeroHour => "Zero Hour",
                app_state::Game::Generals => "Generals",
            };
            let offered = shared
                .launcher
                .as_ref()
                .is_some_and(|launcher| launcher.can_install_client(&shared.paths));
            if offered {
                let failure = install.and_then(|i| i.failure.as_deref());
                return text::installable_view(
                    view,
                    name,
                    failure,
                    shared.page.game_running,
                    language,
                );
            }
            if shared
                .launcher
                .as_ref()
                .is_some_and(LauncherState::needs_generals_folder)
            {
                return text::locate_generals_view(view, language);
            }
            let unavailable = shared
                .launcher
                .as_ref()
                .filter(|launcher| launcher.nothing_offered(&shared.paths));
            match unavailable {
                Some(launcher) => text::not_available_view(
                    view,
                    name,
                    launcher.test_channel_offered() && !launcher.use_test_client(),
                    language,
                ),
                None => text::not_installed_view(view, name, language),
            }
        }
        None => {
            if shared.client_update.waiting() && !page.game_running {
                return text::checking_before_play_view(view, language);
            }
            let update = shared
                .launcher
                .as_ref()
                .filter(|launcher| launcher.can_update_client(&shared.paths))
                .and_then(|launcher| {
                    shared
                        .client_update
                        .get(launcher.game, launcher.delivery_channel())
                });
            if !view.ready {
                return view;
            }
            let newer_launcher = shared.launcher.as_ref().is_some_and(|launcher| {
                shared
                    .client_update
                    .newer_launcher(launcher.game, launcher.delivery_channel())
            });
            if newer_launcher {
                return text::newer_launcher_view(view, language);
            }
            let update = update.map(|latest| latest.release.as_str());
            let failure = install.and_then(|install| install.failure.as_deref());
            let check_failed = shared.client_update.failed();
            text::installed_client_view(view, update, failure, check_failed, language)
        }
    }
}

/// The folder of the client Play runs for the game of the rail, which the Troubleshooting repairs act on.
pub(super) fn play_client(shared: &Shared) -> Option<std::path::PathBuf> {
    shared
        .launcher
        .as_ref()
        .and_then(|launcher| launcher.new_client_folder(&shared.paths))
}

/// The page ignores a repair while a launcher update is pending, so the button follows it too.
/// Maps the page state machine onto the home properties.
pub(super) fn apply_page(ui: &App, shared: &Shared) {
    let (page, language) = (&shared.page, shared.session.language);
    let view = page.view();
    ui.set_game_running(page.game_running);
    apply_home_view(ui, shared);
    ui.set_options_enabled(page.options_enabled());
    ui.set_home_state(match view {
        View::Online => 0,
        View::Checking => 1,
        View::Unavailable => 2,
        View::GameRunning => 3,
    });
    ui.set_home_note(set_text(text::home_note(view, language)));
    // The counters come from the API only. Nothing is shown without a result.
    let stats = page.stats.unwrap_or_default();
    ui.set_has_stats(page.stats.is_some());
    ui.set_lobbies(stats.lobbies.max(0));
    ui.set_lobbies_text(set_text(text::format_count(stats.lobbies, language)));
    ui.set_players_text(set_text(text::format_count(stats.players, language)));
    let (detail, status, tone) = text::network_row(page, language);
    ui.set_net_detail(set_text(detail));
    ui.set_net_status(set_text(status));
    ui.set_net_tone(tone.into());
    apply_runtime(ui, shared);
}

/// The release of each channel for the version picker and the selector.
pub(super) fn apply_channel_labels(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let Some(launcher) = shared.launcher.as_ref() else {
        return;
    };
    let on_test = launcher.use_test_client();
    // Live: the release of the client, or that no feed offers the game on it.
    let live = if !launcher.live_offered() {
        tr!(language, "Not available").to_owned()
    } else {
        let release = if on_test {
            shared.live_release.as_deref()
        } else {
            shared
                .home
                .as_ref()
                .and_then(|home| home.client_release.as_deref())
        };
        match release {
            Some(release) => text::release_label(Some(release), language),
            None if on_test => "\u{2014}".to_owned(),
            None => live_release_label(shared, None),
        }
    };
    ui.set_release_text(set_text(live));
    // Test: the installed release of the pointer, else the client found in the game folder.
    let marker =
        versions::State::read(&layout::install_state_file(&shared.paths, launcher.game)).test;
    let client = shared
        .home
        .as_ref()
        .and_then(|home| home.client_release.as_deref())
        .filter(|_| on_test);
    let (test, full) = text::test_release_label(
        marker.as_ref().map(|marker| marker.release.as_str()),
        client,
        language,
    );
    if launcher.delivery && !launcher.test_channel_offered() {
        ui.set_test_release_text(set_text(tr!(language, "Not available").to_owned()));
        ui.set_test_release_full(set_text(String::new()));
        return;
    }
    ui.set_test_release_text(set_text(test));
    ui.set_test_release_full(set_text(full));
}

/// The quiet note under the status line while Play loads the player's own mods, which online
/// games need on every side. It never holds Play back.
fn apply_mods_note(ui: &App, shared: &Shared) {
    let on = shared
        .launcher
        .as_ref()
        .is_some_and(|launcher| launcher.loads_custom_mods(&shared.paths));
    ui.set_mods_note(if on {
        tr!(
            shared.session.language,
            "Your mods change game data: online games need the same mods."
        )
        .into()
    } else {
        SharedString::default()
    });
}

/// Maps the home view onto the status list, the play bar and the notice area.
pub(super) fn apply_home_view(ui: &App, shared: &Shared) {
    apply_channel_labels(ui, shared);
    apply_folders(ui, shared);
    let view = home_view(shared);
    apply_tasks(ui, shared);
    ui.set_anticheat_value(set_text(view.anticheat.value));
    ui.set_anticheat_warn(view.anticheat.warn);
    ui.set_patch_value(set_text(view.patch.value));
    ui.set_patch_warn(view.patch.warn);
    ui.set_runtime_value(set_text(view.runtime.value));
    ui.set_runtime_warn(view.runtime.warn);
    ui.set_progress(view.progress.unwrap_or(-1.0));
    ui.set_play_text(set_text(view.primary));
    ui.set_can_play(view.primary_enabled);
    ui.global::<Library>().set_play_enabled(launch_open(shared));
    ui.set_play_style(view.style.into());
    ui.set_play_spinner(view.spinner);
    ui.set_status_line(set_text(view.line));
    apply_mods_note(ui, shared);
    ui.set_status_tone(view.tone.into());
    let link = view.link.unwrap_or(text::HomeLink {
        action: text::HomeAction::Primary,
        label: String::new(),
        enabled: false,
    });
    ui.set_status_link_text(set_text(link.label));
    ui.set_status_link_enabled(link.enabled);
    let banner = text::launcher_banner(&shared.page, shared.session.language).unwrap_or_default();
    let b = ui.global::<UpdateBanner>();
    b.set_text(set_text(banner.text));
    b.set_tone(banner.tone.into());
    b.set_progress(banner.progress.unwrap_or(-1.0));
    b.set_action(set_text(banner.action));
    b.set_action_enabled(banner.action_enabled);
}
