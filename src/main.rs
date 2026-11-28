// No console window for release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use generals_online_prototype::{
    Language, Session, Stage, anticheat,
    api::{self, StatsClient},
    app_state::{self, GameMonitor, Home, LauncherState},
    client_folder, compat_flags,
    config::UpdaterSettings,
    crash_report,
    delivery::{self, ContentKeys, DeliveryError, HttpBucket},
    detect::{self, SystemSources},
    dll_search,
    eac::{EacError, EacLocations, EacService, EacStatus, SystemEacRunner},
    eaclog,
    install::{self, LineState},
    layout, legacy, log,
    main_page::{
        AutoLaunch, CheckFailure, ClientNext, ClientUpdateCheck, Effect, Event, LauncherAction,
        MainPage, Network, Offer, PATCH_NOTES_ENABLED, PatchNotes, Primary, RecoveryCheck,
        Secondary, Update, View,
    },
    mapcache,
    patch::{PatchDetector, ReleaseClient},
    patch_pack,
    patch_watch::PatchWatcher,
    paths::AppPaths,
    process::{self, ProcessTable, SystemProcessTable, SystemSpawner},
    restart,
    resume::{self, Task},
    role, selfupdate,
    settings::{
        self,
        json::{Channel, GameSettingsFile, SettingsError},
        reconcile,
    },
    shell, shortcut, single_instance, text, tr, unelevated, uninstall,
    updater::{
        self, Cancel, ManifestCheck, Progress, Sources, UpdateClient, UpdateError,
        helper::{self, RunasElevator},
        inprocess,
        journal::Recovery,
        manifest, prepare, result,
        runtime::{self as vcdownload, RuntimePackage},
    },
    vcruntime::{self, RuntimeAction, RuntimeStatus},
    version::{self, PatchStatus},
    versions,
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
    time::{Duration, Instant, SystemTime},
};

use generals_online_prototype::ui::*;

#[cfg(windows)]
mod drop_target;
mod library_ui;
mod mods_ui;
mod options_ui;
mod prefs_ui;
mod selfupdate_ui;
// The delay-load hook is only installed in the Windows 7 build; elsewhere only its tests use it.
#[cfg(windows)]
#[cfg_attr(not(any(target_vendor = "win7", test)), allow(dead_code))]
mod win7_compat;
mod window_ui;

/// While another process holds the update lock the check runs again after this (audit M7).
const BUSY_RECHECK_DELAY: Duration = Duration::from_secs(5);
/// The channel pointer of the new client is asked again this often while the launcher is open.
/// The content host caches it for about 15 s, so a pushed release shows within about 45 s.
const CLIENT_RECHECK: Duration = Duration::from_secs(20);
/// How long a Play click waits for a running update check before the game starts without it.
const PLAY_WAIT_BUDGET: Duration = Duration::from_secs(10);
/// How long "Installing update" stays on screen before the launcher exits for the helper.
const EXIT_FOR_HELPER_DELAY: Duration = Duration::from_millis(1200);
/// Sandbox only: serve the manifest and package from this base URL (honoured only together
/// with `--data-dir`, so a normal installation can never be pointed elsewhere).
const UPDATE_BASE_OVERRIDE: &str = "GO_LAUNCHER_UPDATE_BASE";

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
    /// What the home read from the game folder (`None` until the first read).
    home: Option<Home>,
    /// The last failure the home reports on its line (cleared by a successful launch).
    home_error: Option<text::HomeError>,
    /// The launch is starting (no game window yet): since when, and what the Easy Anti-Cheat
    /// bootstrapper's log said last.
    starting: Option<(SystemTime, Option<eaclog::Progress>)>,
    /// Stop was clicked once at this time: a second click within [`STOP_ASKS_FOR`] ends the game.
    stop_asked: Option<Instant>,
    /// The player ended the game with Stop now at this time (cleared by the next launch).
    stopped: Option<Instant>,
    /// The release of the legacy client the home last read on the Live channel.
    live_release: Option<String>,
    /// `None` while the service check runs.
    eac_status: Option<EacStatus>,
    eac_busy: bool,
    /// Result line below the anti-cheat action: text and whether it is an error.
    eac_message: Option<(String, bool)>,
    /// The Visual C++ runtime row of Troubleshooting; `None` until the first registry read.
    runtime_status: Option<RuntimeStatus>,
    /// Result line below the runtime action: text and whether it is an error.
    runtime_message: Option<(String, bool)>,
    poll_in_flight: Arc<AtomicBool>,
    timers: Vec<Timer>,
    /// Content updater (spec 4): HTTP client, the last manifest check, the running download.
    updates: Option<Arc<UpdateClient>>,
    manifest: Option<ManifestCheck>,
    update_cancel: Option<Cancel>,
    /// The verified staging of an update whose UAC prompt was declined (or whose helper did not
    /// start): Retry reuses it when it is the same release and verifies again
    /// (`prepare::prepare_or_reuse`); the next start's clean-up removes it otherwise.
    kept_staging: Option<PathBuf>,
    /// The previous helper's report, shown once the home is entered.
    last_result: Option<result::UpdateResult>,
    /// The relaunch after a successful "Update and play": start the game as soon as the home
    /// has finished its checks and offers Play (`MainPage::auto_launch`).
    auto_launch: bool,
    /// Watches the Community Patch file (spec 6.1); restarted whenever the launcher is entered
    /// for a (possibly different) game folder and documents path.
    patch_watcher: Option<PatchWatcher>,
    /// How long the game-running state has lasted (the 10 s warning of spec 3).
    open_watch: process::OpenStateWatch,
    /// Launcher self-update (spec 5): the release check and the update notice on the home.
    self_update: selfupdate_ui::SelfUpdateState,
    /// Setup's Install step: what the Install click does, the Installing screen's state, its
    /// Cancel, and how it ended (the Finished screen or what failed).
    install_plan: Option<install::Plan>,
    install: Option<install::Tracker>,
    install_cancel: Option<Cancel>,
    install_finished: Option<install::Finished>,
    install_error: String,
    /// The install of the new client of a game from the home, and how the last one ended.
    game_install: Option<GameInstall>,
    /// The release the test channel offers for the installed new client of a game, when it is
    /// newer than the installed one.
    client_update: ClientUpdateCheck<delivery::Latest>,
    /// The running install was started for a Play click that waited: the game starts after it.
    play_after_install: bool,
    /// The release whose install was cancelled: it does not install by itself again.
    auto_skip: Option<String>,
    /// The folder the Generals Online client folder is being moved to (S4): Play and folder
    /// changes wait.
    client_move: Option<String>,
}

/// The install of a new client that the home offers (`delivery`): the game, the bytes done and
/// to do, its Cancel, and why it failed.
struct GameInstall {
    game: app_state::Game,
    running: bool,
    done: u64,
    total: u64,
    cancel: Cancel,
    failure: Option<String>,
}

type State = Rc<RefCell<Shared>>;

fn set_text(value: impl Into<String>) -> SharedString {
    SharedString::from(value.into())
}

fn refresh(ui: &App, shared: &Shared) {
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
    ui.set_patch_notes_enabled(PATCH_NOTES_ENABLED);
    ui.global::<Theme>()
        .set_joined_script(session.language.joins_letters());
    ui.global::<Locale>().set_rtl(session.language.is_rtl());
    ui.set_game_path(set_text(session.game_directory.clone()));
    ui.set_setup_anticheat(session.anticheat_index());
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
    // The Installing screen shows the plan's lines with their states; the Ready step the list.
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
    ui.set_desktop_shortcut(session.ready.desktop_shortcut);
    ui.set_start_menu_shortcut(session.ready.start_menu_shortcut);
    ui.set_send_crash_reports(session.ready.send_crash_reports);
}

/// One line of the setup's Ready step.
fn ready_row(session: &Session, step: app_state::ReadyStep) -> ReadyRow {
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

/// The information line at the end of the Ready list for changed retail archives (S14): not a
/// step (state 7: an alert mark instead of the number), nothing runs for it.
fn notice_row(session: &Session) -> Option<ReadyRow> {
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
fn install_row(session: &Session, step: app_state::ReadyStep, state: LineState) -> ReadyRow {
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

/// The Installing, Finished and Couldn't install properties.
fn apply_install(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let (fraction, item) = match (&shared.install_plan, &shared.install) {
        (Some(plan), Some(tracker)) => (
            tracker.fraction,
            tracker
                .current
                .and_then(|index| plan.steps.get(index))
                .map(|&step| text::ready_line(step, None, language).0)
                .unwrap_or_default(),
        ),
        _ => (0.0, String::new()),
    };
    ui.set_install_fraction(fraction);
    ui.set_install_item(set_text(item));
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
}

/// One row of the setup's Games step.
fn game_row(session: &Session, game: app_state::Game) -> GameRow {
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

/// The game of a Games step row (`SETUP_GAMES` order); `None` for any other index.
fn setup_game(index: i32) -> Option<app_state::Game> {
    usize::try_from(index)
        .ok()
        .and_then(|i| app_state::SETUP_GAMES.get(i).copied())
        .filter(|&game| app_state::GENERALS_ENABLED || game != app_state::Game::Generals)
}

fn apply_pills(ui: &App, release: Option<&str>, patch: &PatchStatus, language: Language) {
    let (exe, exe_tone) = text::exe_pill(release, language);
    ui.set_exe_text(set_text(exe));
    ui.set_exe_tone(exe_tone.into());
    let (patch_text, patch_tone) = text::patch_pill(patch, language);
    ui.set_patch_text(set_text(patch_text));
    ui.set_patch_tone(patch_tone.into());
}

/// The facts the home read from the game folder: the release and pills now, the status list and
/// the notice (through the page view) from `apply_page`.
fn apply_home(ui: &App, shared: &mut Shared, home: Home) {
    let language = shared.session.language;
    // A channel that follows the new feed shows its own client only, never the legacy one.
    let follows = shared
        .launcher
        .as_ref()
        .is_some_and(|launcher| launcher.follows_new_client());
    let release = if follows {
        home.client_release.as_deref()
    } else {
        home.release.as_deref()
    };
    apply_pills(ui, release, &home.patch, language);
    match shared.launcher.as_ref() {
        Some(launcher) if !launcher.use_test_client() => {
            shared.live_release = home.release.clone();
        }
        // Started on Test: Live shows its legacy client from the first read, not only after a
        // switch to Live.
        Some(launcher) if !launcher.new_on_live.contains(&launcher.game) => {
            shared.live_release = home.legacy_release.clone();
        }
        _ => {}
    }
    apply_anticheat_choice(ui, &home);
    if let Some(launcher) = shared.launcher.as_ref() {
        ui.global::<ContentInfo>()
            .set_auto_update(launcher.launcher.auto_update());
    }
    shared.home = Some(home);
    apply_page(ui, shared);
}

/// Options > Content & plugins offers the installed anti-cheat providers, the one in use selected.
fn apply_anticheat_choice(ui: &App, home: &Home) {
    let options: Vec<slint::SharedString> = home
        .anticheat_installed
        .iter()
        .map(|provider| anticheat::display_name(provider).into())
        .collect();
    let index = home
        .anticheat_installed
        .iter()
        .position(|provider| provider.eq_ignore_ascii_case(&home.anticheat_provider))
        .map_or(0, |i| i as i32);
    let content = ui.global::<ContentInfo>();
    content.set_anticheat_options(slint::ModelRc::new(slint::VecModel::from(options)));
    content.set_anticheat_index(index);
    // EOS P2P: the renamed client only; Easy Anti-Cheat keeps it on and locked.
    content.set_eos_p2p_shown(home.new_client);
    content.set_eos_p2p(home.eos_p2p);
    content.set_eos_p2p_locked(settings::json::is_easy_anticheat_value(
        &home.anticheat_provider,
    ));
}

/// The page as the game of the rail sees it. The legacy game update belongs to Zero Hour while it
/// runs the legacy client: Generals, and a game on the new feed, neither show it nor wait for it.
fn page_for_game(shared: &Shared) -> MainPage {
    let other = shared.launcher.as_ref().is_some_and(|launcher| {
        launcher.game != app_state::Game::ZeroHour || launcher.follows_new_client()
    });
    if other {
        shared.page.for_other_game()
    } else {
        shared.page.clone()
    }
}

/// A second Stop click within this time ends the game; later the question is dropped.
const STOP_ASKS_FOR: Duration = Duration::from_secs(5);
/// About this long without a game window the Starting line says "Still starting".
const SLOW_START: Duration = Duration::from_secs(20);

/// The line under STARTING: the bootstrapper's step when its log says one, "Still starting" past
/// [`SLOW_START`]. The button state never depends on the log.
fn starting_step(since: SystemTime, progress: Option<&eaclog::Progress>) -> text::Starting {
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
fn selected_release(shared: &Shared) -> Option<String> {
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
    Some(live_release_label(shared, home.release.as_deref()))
}

/// The Live release as the client selector and the Ready line show it. A legacy client whose
/// release cannot be read (no embedded identity, no marker) is installed, its release unknown.
fn live_release_label(shared: &Shared, release: Option<&str>) -> String {
    let language = shared.session.language;
    let client_present = shared
        .launcher
        .as_ref()
        .is_some_and(|launcher| launcher.game_dir.join(process::LIVE_EXE).is_file());
    match release {
        None if client_present => tr!(language, "Unknown release").to_owned(),
        release => text::release_label(release, language),
    }
}

/// The home view of the current state: the status list and the one status place (the button,
/// its line and link).
fn home_view(shared: &Shared) -> text::HomeView {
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

fn home_view_of(shared: &Shared) -> text::HomeView {
    let page = page_for_game(shared);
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
        return text::installing_view(view, install.done, install.total, language);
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

/// Removes the harmful compatibility settings of the rail game's exes (the repair step).
fn clean_compat_flags(shared: &Shared) {
    if let Some(launcher) = &shared.launcher {
        compat_flags::clean_current_user(&shared.paths, launcher.game, launcher.retail_dir());
    }
}

/// The client Play runs for the game of the rail, which the Troubleshooting repairs act on.
fn play_client(shared: &Shared) -> Option<app_state::PlayClient> {
    shared
        .launcher
        .as_ref()
        .and_then(|launcher| launcher.play_client(&shared.paths))
}

/// The page ignores a repair while a launcher update is pending, so the button follows it too.
fn repair_installation_allowed(
    page: &MainPage,
    client: Option<&app_state::PlayClient>,
    client_move: bool,
) -> bool {
    client.is_some() && page.options_enabled() && !page.launcher_blocks() && !client_move
}

/// Maps the page state machine onto the home properties.
fn apply_page(ui: &App, shared: &Shared) {
    let (page, language) = (&shared.page, shared.session.language);
    let view = page.view();
    ui.set_game_running(page.game_running);
    apply_home_view(ui, shared);
    ui.set_options_enabled(page.options_enabled());
    ui.set_patch_notes_available(page.patch_notes.is_some());
    ui.set_patch_notes_release(set_text(
        page.patch_notes
            .as_ref()
            .map(|notes| language.isolate(&notes.release).into_owned())
            .unwrap_or_default(),
    ));
    let client = play_client(shared);
    let d = ui.global::<Diagnostics>();
    d.set_install_repair_enabled(repair_installation_allowed(
        page,
        client.as_ref(),
        shared.client_move.is_some(),
    ));
    d.set_client_missing(shared.launcher.is_some() && client.is_none());
    ui.set_home_state(match view {
        View::Online => 0,
        View::Checking => 1,
        View::Unavailable => 2,
        View::GameRunning => 3,
    });
    ui.set_home_note(set_text(text::home_note(view, language)));
    // The counters come from the API only; nothing is shown without a result.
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

/// Maps the home view onto the status list, the play bar and the notice area.
/// The release of each channel for the version picker and the selector.
fn apply_channel_labels(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let Some(launcher) = shared.launcher.as_ref() else {
        return;
    };
    let on_test = launcher.use_test_client();
    // Live: the release of the legacy client, or that no feed offers the game on it.
    let live = if !launcher.live_offered() {
        tr!(language, "Not available").to_owned()
    } else {
        let release = if on_test {
            shared.live_release.as_deref()
        } else {
            shared
                .home
                .as_ref()
                .and_then(|home| home.release.as_deref())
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
    // Only the new client of Test, never the legacy client of the retail folder.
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
    ui.set_test_release_text(set_text(test));
    ui.set_test_release_full(set_text(full));
}

/// The task list and the ring of the Tasks button: background work Play did not start (the
/// Easy Anti-Cheat setup of Options). Downloads and installs Play started are on the button.
fn apply_tasks(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let mut rows = Vec::new();
    if shared.eac_busy {
        rows.push(TaskRow {
            icon: "shield".into(),
            title: tr!(language, "Easy Anti-Cheat install").into(),
            state: tr!(language, "Running").into(),
            detail: SharedString::new(),
            progress: -1.0,
            cancellable: false,
        });
    }
    // Nothing in the background: the Tasks button hides, and its list closes with it.
    if rows.is_empty() {
        ui.set_tasks_open(false);
    }
    ui.set_tasks_progress(if rows.is_empty() { -1.0 } else { 0.25 });
    ui.set_tasks(ModelRc::new(VecModel::from(rows)));
}

fn apply_home_view(ui: &App, shared: &Shared) {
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

/// Maps the Visual C++ runtime state onto the Troubleshooting row, its Install / Repair button
/// and the result line.
fn apply_runtime(ui: &App, shared: &Shared) {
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
    let busy = shared.page.busy();
    let (action, enabled) = text::runtime_action(status, busy, language);
    d.set_runtime_action_text(set_text(action));
    d.set_runtime_action_enabled(enabled && !shared.page.game_running && shared.launcher.is_some());
    let (message, is_error) = shared.runtime_message.clone().unwrap_or_default();
    d.set_runtime_message(set_text(message));
    d.set_runtime_message_error(is_error);
}

/// Reads the Visual C++ runtime from the registry (a few key reads, off the UI thread) and tells
/// the home and the Troubleshooting row. Read-only: nothing is ever installed from here.
fn spawn_runtime_check(ui: &App, state: &State) {
    let (minimum, runtime) = {
        let s = state.borrow();
        (
            s.updater.game_runtime.minimum_version.clone(),
            s.runtime.clone(),
        )
    };
    let handle = runtime.spawn_blocking(move || vcruntime::detect_system(&minimum));
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok(status) = handle.await else { return };
        let Some(ui) = weak.upgrade() else { return };
        apply_runtime_status(&ui, &state, status);
    });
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
fn spawn_runtime_install(ui: &App, state: &State, action: RuntimeAction) {
    let cancel = Cancel::new();
    let (settings, temp_root, data_dir, table, runtime) = {
        let mut s = state.borrow_mut();
        s.update_cancel = Some(cancel.clone());
        s.runtime_message = None;
        (
            s.updater.clone(),
            s.paths.temp_root(),
            s.paths.override_root().map(PathBuf::from),
            s.table.clone(),
            s.runtime.clone(),
        )
    };
    let (sender, mut receiver) = tokio::sync::watch::channel(None::<Progress>);
    let task = runtime.spawn(async move {
        if process::is_game_running(table.as_ref()) {
            return Err(UpdateError::GameRunning);
        }
        let package = RuntimePackage::from_settings(&settings.game_runtime.for_this_system())?;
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
        if process::is_game_running(table.as_ref()) {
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

/// Installs the new client of the game of the rail from the bucket into its game folder in the
/// data folder, which needs no administrator rights. The legacy client keeps its own pipeline in
/// the retail folder. The Install button of the home starts it, and so does a Repair of the new
/// client, which installs the release of the channel again even when its sequence is installed.
fn spawn_game_install(ui: &App, state: &State) {
    let cancel = Cancel::new();
    let (game, folder, retail, state_path, channel, keys, bases, runtime) = {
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
        let game = launcher.game;
        let retail = launcher.retail_dir().to_path_buf();
        let folder = layout::game_folder(
            &s.paths,
            game,
            layout::Location::AppData,
            launcher.retail_dir(),
        );
        let state_path = layout::install_state_file(&s.paths, game);
        let channel = launcher.delivery_channel();
        let (keys, bases) = (
            s.updater.delivery.content_keys.clone(),
            s.updater.delivery.base_urls.clone(),
        );
        let running = process::is_game_running(s.table.as_ref());
        let runtime = s.runtime.clone();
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
            game, folder, retail, state_path, channel, keys, bases, runtime,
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
            },
            &cancel,
            &|done, total| {
                let _ = sender.send((done, total));
            },
        )?;
        install_state.set(
            channel,
            delivery::Marker {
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
        Ok(installed)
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
        let failure = match outcome {
            Ok(Ok(installed)) => {
                log::info(
                    "Delivery",
                    &format!(
                        "Installed release {} ({} files written, {} linked)",
                        installed.release, installed.written, installed.linked
                    ),
                );
                None
            }
            Ok(Err(DeliveryError::Cancelled)) => None,
            Ok(Err(error)) => {
                log::warning("Delivery", &format!("Install failed: {error}"));
                Some(error.to_string())
            }
            Err(error) => {
                log::warning("Delivery", &format!("The install task failed: {error}"));
                Some(error.to_string())
            }
        };
        {
            let mut guard = state.borrow_mut();
            let s = &mut *guard;
            if cancelled && let Some(launcher) = s.launcher.as_ref() {
                s.auto_skip = s
                    .client_update
                    .get(launcher.game, launcher.delivery_channel())
                    .map(|latest| latest.release.clone());
            }
            s.client_update.clear();
            s.game_install = failure.map(|failure| GameInstall {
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
        if std::mem::take(&mut state.borrow_mut().play_after_install) && installed_ok {
            start_game(&ui, &state);
        }
    });
}

/// Asks the test channel which release it offers for the installed new client of the game of the
/// rail, off the UI thread, and shows an Update notice when it is newer than the installed one. A
/// failed check shows nothing, the next home refresh asks again.
fn spawn_client_update_check(ui: &App, state: &State) {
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
            Ok(Err(error @ DeliveryError::Unsupported(_))) => {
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
fn recheck_client_update(ui: &App, state: &State) {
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
fn after_client_check(ui: &App, state: &State) {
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
/// pointer. A game with one runs the new client on the live channel as it does on test, a game
/// without one stays on the legacy client. The answer is kept in `live-feed.json`, so an offline start decides as the last one did.
fn spawn_feed_check(ui: &App, state: &State) {
    let (keys, bases, known, runtime) = {
        let s = state.borrow();
        let Some(launcher) = s.launcher.as_ref().filter(|launcher| launcher.delivery) else {
            return;
        };
        (
            s.updater.delivery.content_keys.clone(),
            s.updater.delivery.base_urls.clone(),
            launcher.new_on_live.clone(),
            s.runtime.clone(),
        )
    };
    let task = runtime.spawn_blocking(move || {
        let keys = ContentKeys::parse(&keys).ok()?;
        let bucket = HttpBucket::new(&bases).ok()?;
        let games: Vec<_> = [app_state::Game::ZeroHour, app_state::Game::Generals]
            .into_iter()
            .filter(|game| delivery::resolve_live(&bucket, &keys, *game, known.contains(game)))
            .collect();
        Some(games)
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok(Some(games)) = task.await else { return };
        let Some(ui) = weak.upgrade() else { return };
        let path = {
            let mut s = state.borrow_mut();
            let path = layout::live_feed_file(&s.paths);
            let Some(launcher) = s.launcher.as_mut() else {
                return;
            };
            if launcher.new_on_live == games {
                return;
            }
            launcher.new_on_live.clone_from(&games);
            path
        };
        if let Err(error) = delivery::write_live_games(&path, &games) {
            log::warning(
                "Delivery",
                &format!("Could not write the live feed state: {error}"),
            );
        }
        apply_home_view(&ui, &state.borrow());
        rerun_client_plugins(&ui, &state, true);
        spawn_home_refresh(&ui, &state);
        spawn_eac_inspect(&ui, &state);
    });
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
    ui.set_eac_action_enabled(
        enabled && !shared.page.game_running && play_client(shared).is_some(),
    );
    let (message, is_error) = shared.eac_message.clone().unwrap_or_default();
    ui.set_eac_message(set_text(message));
    ui.set_eac_message_error(is_error);
    // The home's anti-cheat row and notice follow the same state.
    apply_home_view(ui, shared);
}

/// Feeds one event to the page state machine, redraws and performs the requested effects.
fn dispatch(ui: &App, state: &State, event: Event) {
    let (effects, back_online) = {
        let mut s = state.borrow_mut();
        let was_running = s.page.game_running;
        let was_online = s.page.network == Network::Online;
        s.page.new_client = s
            .launcher
            .as_ref()
            .is_some_and(|launcher| launcher.runs_new_client(&s.paths));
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
            Effect::CheckUpdates => spawn_update_check(ui, state),
            Effect::StartUpdate { repair } => {
                if repair {
                    clean_compat_flags(&state.borrow());
                }
                spawn_update(ui, state, repair);
            }
            Effect::RepairClient => {
                clean_compat_flags(&state.borrow());
                spawn_game_install(ui, state);
            }
            Effect::CancelUpdate => {
                if let Some(cancel) = &state.borrow().update_cancel {
                    cancel.cancel();
                }
            }
            Effect::ExitForHelper => exit_for_helper(),
            Effect::StartRecovery => spawn_recovery(ui, state),
            Effect::ScheduleBusyRecheck => {
                let (weak, state) = (ui.as_weak(), state.clone());
                Timer::single_shot(BUSY_RECHECK_DELAY, move || {
                    if let Some(ui) = weak.upgrade() {
                        dispatch(&ui, &state, Event::BusyRecheck);
                    }
                });
            }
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

/// "Update and play": once the relaunched home has finished its checks the game starts through
/// the same path as the Play button (map cache, EAC / channel / offline rules, the pending
/// restart gate). The intent is dropped as soon as the page offers anything but Play.
fn maybe_auto_launch(ui: &App, state: &State) {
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
                "Not starting the game after the update: the launcher shows something else",
            );
        }
        AutoLaunch::Launch => {
            state.borrow_mut().auto_launch = false;
            log::info(
                "Game",
                "Starting the game after the update (Update and play)",
            );
            start_game(ui, state);
        }
    }
}

/// The helper waits for this process to exit (`--parent-pid`), so close shortly after it
/// started, once "Installing update" was drawn.
fn exit_for_helper() {
    log::info(updater::AREA, "Closing the launcher for the update helper");
    Timer::single_shot(EXIT_FOR_HELPER_DELAY, || {
        let _ = slint::quit_event_loop();
    });
}

/// The update client: the configured CDNs, or the sandbox override (only with `--data-dir`).
fn create_update_client(paths: &AppPaths, settings: &UpdaterSettings) -> Option<UpdateClient> {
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

/// First a leftover journal of an interrupted update is undone (or
/// reported when that needs elevation, or when a helper is still applying), then the manifest,
/// the server gate and the identities decide whether an update is required. Afterwards the
/// patch-notes link is resolved.
fn spawn_update_check(ui: &App, state: &State) {
    let (client, settings, game_dir, documents, runtime) = {
        let s = state.borrow();
        let Some(launcher) = &s.launcher else {
            return;
        };
        (
            s.updates.clone(),
            s.updater.clone(),
            launcher.game_dir.clone(),
            s.paths.documents_data().to_path_buf(),
            s.runtime.clone(),
        )
    };
    let task = runtime.spawn(async move {
        let (game, docs) = (game_dir.clone(), documents.clone());
        let recovery =
            tokio::task::spawn_blocking(move || helper::recover_in_process(&game, &docs))
                .await
                .unwrap_or_else(|e| Err(UpdateError::Io(std::io::Error::other(e))));
        let recovery = match recovery {
            Ok(Recovery::Nothing | Recovery::Completed) => RecoveryCheck::Clean,
            Ok(Recovery::RolledBack) => RecoveryCheck::RolledBack,
            Err(UpdateError::Busy) => RecoveryCheck::Busy,
            // No recovery can undo it: "Repair the game" sets it aside (audit M8).
            Err(error @ UpdateError::JournalUnusable(_)) => {
                log::warning(updater::AREA, &format!("{error}"));
                RecoveryCheck::Unusable
            }
            Err(error) => {
                log::warning(
                    updater::AREA,
                    &format!("The interrupted update could not be undone here: {error}"),
                );
                RecoveryCheck::NeedsElevation
            }
        };
        let legacy = |check| (recovery, CheckDone::Legacy(check));
        let Some(client) = client else {
            return legacy(None);
        };
        // The whole check (manifest, gate) gives up after the client's budget: every CDN's
        // budget plus the gate's plus a margin, larger than the worst failover path (30 s with
        // the two CDNs, `updater::client::SOURCE_BUDGET`). Play stays disabled while it runs.
        let check = match tokio::time::timeout(client.check_budget(), client.fetch_manifest()).await
        {
            Ok(Ok(check)) => check,
            Ok(Err(error)) => {
                log::warning(updater::AREA, &format!("Update check failed: {error}"));
                return legacy(None);
            }
            Err(_) => {
                log::warning(updater::AREA, "Update check timed out");
                return legacy(None);
            }
        };
        let (game, gate_settings, gate_check) = (game_dir.clone(), settings.clone(), check.clone());
        let required = tokio::task::spawn_blocking(move || {
            updater::update_required(
                &game,
                &gate_settings,
                &gate_check.manifest,
                gate_check.approved_crc,
            )
        })
        .await
        .unwrap_or(true);
        // "What's new": the offered release, else the installed one (manifest notes only when
        // they describe the installed release).
        let identity = check.manifest.release_identity(&settings);
        let installed = version::installed_release_identity(&game_dir, &settings);
        let (notes_identity, notes) = if required {
            (Some(identity.clone()), check.manifest.release_notes.clone())
        } else {
            let same = installed
                .as_deref()
                .is_some_and(|i| i.eq_ignore_ascii_case(&identity));
            (
                installed,
                check.manifest.release_notes.clone().filter(|_| same),
            )
        };
        // Nothing is requested while the feature is off.
        let patch_notes = match notes_identity.filter(|_| PATCH_NOTES_ENABLED) {
            Some(id) => {
                let candidates = manifest::patch_notes_candidates(&settings, &id, notes.as_deref());
                client
                    .find_patch_notes(&candidates)
                    .await
                    .map(|url| PatchNotes {
                        url: url.to_string(),
                        release: id,
                    })
            }
            None => None,
        };
        legacy(Some(Box::new((check, required, identity, patch_notes))))
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        let Some(ui) = weak.upgrade() else { return };
        let Ok((recovery, done)) = outcome else {
            dispatch(&ui, &state, Event::UpdateCheckFailed);
            return;
        };
        if recovery != RecoveryCheck::Clean {
            dispatch(&ui, &state, Event::Recovery(recovery));
        }
        let check = match done {
            CheckDone::Legacy(check) => check.map(|check| *check),
        };
        match check {
            Some((check, required, identity, patch_notes)) => {
                let size = check.manifest.size;
                state.borrow_mut().manifest = Some(check);
                let offer = required.then_some(Offer {
                    version: identity,
                    size,
                    repair: false,
                });
                if let Some(offer) = &offer {
                    log::info(
                        updater::AREA,
                        &format!("Update available: {}", offer.version),
                    );
                }
                dispatch(&ui, &state, Event::UpdateChecked(offer));
                dispatch(&ui, &state, Event::PatchNotes(patch_notes));
            }
            None => dispatch(&ui, &state, Event::UpdateCheckFailed),
        }
    });
}

/// The legacy check: the manifest, whether an update is required, the release identity and the
/// patch notes.
type LegacyCheck = (ManifestCheck, bool, String, Option<PatchNotes>);

/// What the update check found.
enum CheckDone {
    /// The legacy manifest check (`None`: it failed).
    Legacy(Option<Box<LegacyCheck>>),
}

/// EOS P2P in effect (Easy Anti-Cheat chosen, or on in client.json): updates install its plugin.
fn eos_p2p_on(paths: &AppPaths) -> bool {
    // A missing or unreadable settings.json names no provider.
    let anticheat = GameSettingsFile::try_load(&paths.settings_json())
        .ok()
        .flatten()
        .map(|settings| settings.plugins.anticheat)
        .unwrap_or_default();
    settings::client::eos_p2p_effective(
        &anticheat,
        settings::client::read_eos_p2p(&paths.client_json()),
    )
}

/// What a game update attempt reports to the home while it runs.
#[derive(Clone)]
enum UpdateStep {
    Progress(Progress),
    /// No elevation is needed: the launcher applies the update itself now.
    InstallingHere,
}

/// How a prepared update was started.
enum UpdateStart {
    /// The elevated helper runs it; the launcher closes for it.
    Helper,
    /// The launcher applied it itself (`updater::inprocess`), with the helper's report.
    Applied(result::UpdateResult),
}

/// The old Inno Setup install's per-machine pieces are on this machine (the elevated helper
/// retires them after an update). Never looked at in a `--data-dir` sandbox, where the helper
/// does not retire anything either.
fn old_machine_install(data_dir: Option<&std::path::Path>) -> bool {
    data_dir.is_none()
        && legacy::find_old_install(&legacy::Folders::system(), &legacy::SystemRegistry, &[]).inno
}

/// Update or repair: download, verify, extract (or reuse the verified download a declined
/// prompt kept), then apply it here when the game and Documents folders are writable and nothing
/// needs an administrator (`updater::inprocess`), else start the elevated helper. Progress
/// arrives through a watch channel; the result ends the attempt. A repair sets an unusable
/// journal aside.
fn spawn_update(ui: &App, state: &State, repair: bool) {
    let cancel = Cancel::new();
    let (
        client,
        settings,
        manifest,
        game_dir,
        paths,
        table,
        runtime,
        with_runtime,
        install_eos,
        kept,
    ) = {
        let mut s = state.borrow_mut();
        s.update_cancel = Some(cancel.clone());
        let launcher = s.launcher.as_ref().map(|l| l.game_dir.clone());
        (
            s.updates.clone(),
            s.updater.clone(),
            if repair { None } else { s.manifest.clone() },
            launcher,
            s.paths.clone(),
            s.table.clone(),
            s.runtime.clone(),
            // A missing runtime is staged with the update: one UAC prompt covers both.
            s.page.runtime_needed(),
            eos_p2p_on(&s.paths),
            s.kept_staging.take(),
        )
    };
    let documents = paths.documents_data().to_path_buf();
    let temp_root = paths.temp_root();
    let data_dir = paths.override_root().map(PathBuf::from);
    let (sender, mut receiver) = tokio::sync::watch::channel(None::<UpdateStep>);
    // The staging folder the attempt leaves for a retry (set when it is not used up).
    let leftover = Arc::new(std::sync::Mutex::new(None::<PathBuf>));
    let keep = leftover.clone();
    let task = runtime.spawn(async move {
        let set_keep = |staging: Option<PathBuf>| {
            if let Ok(mut slot) = keep.lock() {
                *slot = staging;
            }
        };
        // Until it is looked at, a kept download stays kept.
        set_keep(kept.clone());
        let client = client.ok_or_else(|| UpdateError::Download("no HTTP client".into()))?;
        let game_dir = game_dir.ok_or(UpdateError::NoGameFolder)?;
        // Before the download: the helper cannot update an unknown folder.
        prepare::require_target(&game_dir)?;
        if process::is_game_running(table.as_ref()) {
            return Err(UpdateError::GameRunning);
        }
        // Repair (and a retry without a loaded manifest) fetches a fresh manifest (spec 4.6).
        let check = match manifest {
            Some(check) => check,
            None => client.fetch_manifest().await?,
        };
        let current_exe = std::env::current_exe()?;
        let updates_root = temp_root.clone();
        let progress = {
            let sender = sender.clone();
            move |p: Progress| {
                let _ = sender.send(Some(UpdateStep::Progress(p)));
            }
        };
        // Reused (verified again) or deleted here; a fresh download otherwise.
        set_keep(None);
        let prepared = prepare::prepare_or_reuse(
            &client,
            &check,
            &settings,
            &updates_root,
            &current_exe,
            kept.as_deref(),
            Some(&prepare::SpaceCheck {
                probe: &updater::diskspace::SystemFreeSpace,
                game_dir: &game_dir,
            }),
            &progress,
            &cancel,
        )
        .await?;
        // The runtime is optional for the update: when its download fails, the files are still
        // installed and the home offers the runtime afterwards.
        let mut runtime_action = None;
        if with_runtime {
            let staged =
                match RuntimePackage::from_settings(&settings.game_runtime.for_this_system()) {
                    Ok(package) => {
                        vcdownload::stage(
                            &vcdownload::http_client()
                                .map_err(|e| UpdateError::Download(e.to_string()))?,
                            &package,
                            &prepared.staging,
                            &progress,
                            &cancel,
                        )
                        .await
                    }
                    Err(error) => Err(error),
                };
            match staged {
                Ok(_) => runtime_action = Some(RuntimeAction::Install),
                Err(UpdateError::Cancelled) => {
                    prepare::delete_staging(&updates_root, &prepared.staging);
                    return Err(UpdateError::Cancelled);
                }
                Err(error) => log::warning(
                    updater::AREA,
                    &format!("The runtime was not staged with the update: {error}"),
                ),
            }
        }
        // Updates never run while the game runs.
        if process::is_game_running(table.as_ref()) {
            prepare::delete_staging(&updates_root, &prepared.staging);
            return Err(UpdateError::GameRunning);
        }
        // "Update and play": a repair is started from Options and never plays.
        let play_after = !repair;
        // Where it runs: here when both folders are writable and nothing needs an administrator
        // (LAUNCHER_LIFECYCLE §4); any doubt keeps the elevated helper.
        let needs = inprocess::Needs {
            install_eac: false,
            runtime: runtime_action.is_some(),
            old_machine_install: old_machine_install(data_dir.as_deref()),
        };
        let facts = inprocess::probe(
            &game_dir,
            &documents,
            &prepared.staging,
            data_dir.as_deref(),
            needs,
        );
        let route = inprocess::route(&facts);
        log::info(
            updater::AREA,
            &format!("Update route: {route:?} ({facts:?})"),
        );
        if route == inprocess::Route::InProcess {
            let _ = sender.send(Some(UpdateStep::InstallingHere));
            let request = prepare::apply_request(&prepared, &game_dir, &documents, install_eos);
            let (apply_settings, apply_paths, apply_table) =
                (settings.clone(), paths.clone(), table.clone());
            let applied = tokio::task::spawn_blocking(move || {
                inprocess::apply(
                    &request,
                    &apply_settings,
                    &apply_paths,
                    &updater::apply::SystemEacInstaller,
                    &|| process::is_game_running(apply_table.as_ref()),
                    play_after,
                    repair,
                )
            })
            .await
            .map_err(|e| UpdateError::Io(std::io::Error::other(e)))?;
            if applied.report.ok {
                prepare::delete_staging(&updates_root, &prepared.staging);
                return Ok(UpdateStart::Applied(applied.report));
            }
            // The verified download stays for the retry.
            set_keep(Some(prepared.staging.clone()));
            if !applied.needs_elevation {
                return Ok(UpdateStart::Applied(applied.report));
            }
            log::warning(
                updater::AREA,
                "A file could not be replaced without administrator rights; asking for them",
            );
        }
        progress(Progress::WaitingForPermission);
        log::info(
            updater::AREA,
            "Starting the update helper (administrator permission)",
        );
        let staging = prepared.staging.clone();
        let started = tokio::task::spawn_blocking(move || {
            prepare::start_update_helper(
                &prepared,
                &prepare::UpdateHelper {
                    target: &game_dir,
                    documents: &documents,
                    install_eac: false,
                    install_eos,
                    play_after,
                    runtime: runtime_action,
                    restart_executable: &current_exe,
                    parent_pid: std::process::id(),
                    data_dir: data_dir.as_deref(),
                    set_aside_journal: repair,
                },
                &RunasElevator,
                &updates_root,
            )
        })
        .await
        .map_err(|e| UpdateError::Io(std::io::Error::other(e)))?;
        match started {
            Ok(()) => Ok(UpdateStart::Helper),
            Err(error) => {
                // A declined prompt or a failed start keeps the verified download (audit H2).
                set_keep(Some(staging));
                Err(error)
            }
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        while receiver.changed().await.is_ok() {
            let step = receiver.borrow_and_update().clone();
            let Some(ui) = weak.upgrade() else { return };
            match step {
                Some(UpdateStep::Progress(progress)) => {
                    dispatch(&ui, &shared, Event::UpdateProgress(progress));
                }
                Some(UpdateStep::InstallingHere) => {
                    dispatch(&ui, &shared, Event::InstallingHere);
                }
                None => {}
            }
        }
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        let Some(ui) = weak.upgrade() else { return };
        let language = state.borrow().session.language;
        {
            let mut s = state.borrow_mut();
            s.update_cancel = None;
            s.kept_staging = leftover.lock().ok().and_then(|mut slot| slot.take());
        }
        if matches!(outcome, Ok(Ok(UpdateStart::Applied(_)))) {
            // The progress task may not have shown this step yet: the result needs it.
            dispatch(&ui, &state, Event::InstallingHere);
        }
        let event = match outcome {
            Ok(Ok(UpdateStart::Helper)) => Event::HelperStarted,
            Ok(Ok(UpdateStart::Applied(report))) if report.ok => {
                log::info(
                    updater::AREA,
                    &format!("Installed release {} without elevation", report.version),
                );
                if report.should_auto_launch() {
                    // "Update and play": once the check confirms the release (no relaunch).
                    state.borrow_mut().auto_launch = true;
                }
                Event::UpdateInstalled
            }
            Ok(Ok(UpdateStart::Applied(report))) => Event::LastUpdateFailed {
                message: report
                    .message
                    .as_deref()
                    .map(|m| text::helper_failure_text(m, language))
                    .unwrap_or_default(),
                restored: report.restored,
            },
            Ok(Err(UpdateError::Cancelled)) => {
                log::info(updater::AREA, "Update cancelled");
                Event::UpdateFailed {
                    message: String::new(),
                    cancelled: true,
                }
            }
            Ok(Err(error)) => {
                log::warning(updater::AREA, &format!("Update failed: {error}"));
                Event::UpdateFailed {
                    message: text::update_error_text(&error, language),
                    cancelled: false,
                }
            }
            Err(error) => {
                log::warning(updater::AREA, &format!("Update task failed: {error}"));
                Event::UpdateFailed {
                    message: text::update_error_text(
                        &UpdateError::Io(std::io::Error::other(error.to_string())),
                        language,
                    ),
                    cancelled: false,
                }
            }
        };
        dispatch(&ui, &state, event);
    });
}

/// "Restore installation": the elevated helper undoes the interrupted update, then relaunches.
fn spawn_recovery(ui: &App, state: &State) {
    let (game_dir, documents, data_dir, runtime) = {
        let s = state.borrow();
        let Some(launcher) = &s.launcher else { return };
        (
            launcher.game_dir.clone(),
            s.paths.documents_data().to_path_buf(),
            s.paths.override_root().map(PathBuf::from),
            s.runtime.clone(),
        )
    };
    let task = runtime.spawn_blocking(move || {
        let exe = std::env::current_exe()?;
        // The helper copy runs from the updates folder so the launcher itself can be replaced.
        let args =
            helper::recover_arguments(&game_dir, &documents, Some(&exe), data_dir.as_deref());
        let working_dir = exe.parent().map(PathBuf::from).unwrap_or_default();
        helper::Elevator::launch(&RunasElevator, &exe, &args, &working_dir)
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        let Some(ui) = weak.upgrade() else { return };
        let warning = match outcome {
            Ok(Ok(())) => return exit_for_helper(),
            Ok(Err(error)) => format!("Recovery helper not started: {error}"),
            Err(error) => format!("Recovery task failed: {error}"),
        };
        log::warning(updater::AREA, &warning);
        dispatch(&ui, &state, Event::Recovery(RecoveryCheck::NeedsElevation));
    });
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

/// The `App` stage of the launcher (`refresh`).
const LAUNCHER_STAGE: i32 = 4;
/// How often the settings files' modification times are read.
const SETTINGS_POLL: Duration = Duration::from_secs(2);

/// Runs the settings reconciliation (`settings::reconcile`), unless the state is in use (a
/// window event that arrives inside a borrow) or a game runs, because a game rewrites its
/// Options.ini when it exits. An open Options page without unsaved edits then shows the files.
fn reconcile_now(ui: &App, state: &State, trigger: reconcile::Trigger) {
    {
        let Ok(s) = state.try_borrow() else {
            return;
        };
        if s.page.game_running || process::any_game_running(s.table.as_ref()) {
            return;
        }
        reconcile::reconcile_now(&s.paths, trigger);
    }
    prefs_ui::reload_if_clean(ui, state);
}

/// One process poll on a blocking worker; at most one at a time.
fn spawn_process_poll(ui: &App, state: &State) {
    let (monitor, table, runtime, flag) = {
        let s = state.borrow();
        (
            s.monitor.clone(),
            s.table.clone(),
            s.runtime.clone(),
            s.poll_in_flight.clone(),
        )
    };
    if flag.swap(true, Ordering::SeqCst) {
        return;
    }
    // While a launch starts, the Easy Anti-Cheat log gives the line under the button.
    let handle = runtime.spawn_blocking(move || {
        let game = monitor.poll();
        let log = match game {
            process::GameState::Starting { since } => {
                eaclog::root().and_then(|root| eaclog::read_since(&root, since))
            }
            _ => None,
        };
        let retail = process::running_retail(table.as_ref(), process::running_images);
        (game, log, retail)
    });
    let (weak, shared, release) = (ui.as_weak(), state.clone(), flag.clone());
    let spawned = slint::spawn_local(async move {
        let result = handle.await;
        release.store(false, Ordering::SeqCst);
        if let (Some(ui), Ok((game, log, retail))) = (weak.upgrade(), result) {
            let was_running = ui.get_game_running();
            let running = game.running();
            note_start(&shared, game, log);
            if shared.borrow().page.retail != retail {
                dispatch(&ui, &shared, Event::RetailRunning(retail));
            }
            dispatch(&ui, &shared, Event::GameRunning(running));
            if was_running && !ui.get_game_running() {
                reconcile_now(&ui, &shared, reconcile::Trigger::GameEnded);
            }
            warn_if_open_state_persists(&shared, running);
        }
    });
    if spawned.is_err() {
        flag.store(false, Ordering::SeqCst);
    }
}

/// Keeps the Starting state of the home: since when and the bootstrapper's last step. A result
/// other than "loaded" becomes the home's launch failure (the red line with Repair), and so does
/// a start that ended before any game window showed.
fn note_start(state: &State, game: process::GameState, log: Option<eaclog::Progress>) {
    let mut s = state.borrow_mut();
    if !game.running() {
        s.stop_asked = None;
        if s.starting.is_some() && s.home_error.is_none() {
            log::warning("Game", "The game closed before its window opened");
            s.home_error = Some(text::HomeError::closed_while_starting(s.session.language));
        }
    }
    let process::GameState::Starting { since } = game else {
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
fn warn_if_open_state_persists(state: &State, running: bool) {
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
                &process::open_state_warning(&process::describe_running_processes(table.as_ref())),
            );
        });
    }
}

/// Anti-cheat service check, run when Options opens (blocks up to 10 s, so off the UI thread).
fn spawn_eac_inspect(ui: &App, state: &State) {
    let (eac, folder, runtime) = {
        let mut s = state.borrow_mut();
        if s.eac_busy {
            return;
        }
        s.eac_status = None;
        apply_eac(ui, &s);
        let Some(launcher) = &s.launcher else { return };
        // The folder of the client that starts holds its own Easy Anti-Cheat setup and names its
        // own product.
        (
            s.eac.clone(),
            launcher.anticheat_folder(&s.paths),
            s.runtime.clone(),
        )
    };
    let handle = runtime.spawn_blocking(move || eac.inspect(&folder));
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
    let (eac, folder, runtime, table) = {
        let mut s = state.borrow_mut();
        let clickable = text::eac_action(s.eac_status.as_ref(), s.eac_busy, s.session.language).1;
        let Some(launcher) = &s.launcher else { return };
        if !clickable || s.page.game_running || launcher.play_client(&s.paths).is_none() {
            return;
        }
        let folder = launcher.anticheat_folder(&s.paths);
        s.eac_busy = true;
        s.eac_message = None;
        apply_eac(ui, &s);
        (s.eac.clone(), folder, s.runtime.clone(), s.table.clone())
    };
    let handle = runtime.spawn_blocking(move || {
        eac.change(&folder, true, &|| process::is_game_running(table.as_ref()))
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
    let (paths, updater, game, game_dir, clients, use_test_client, new_client, runtime) = {
        let s = state.borrow();
        let Some(launcher) = &s.launcher else {
            return;
        };
        (
            s.paths.clone(),
            s.updater.clone(),
            launcher.game,
            launcher.retail_dir().to_path_buf(),
            crate::settings::json::ClientsConfig::legacy().clone(),
            launcher.use_test_client(),
            launcher.new_client_allowed(),
            s.runtime.clone(),
        )
    };
    let handle = runtime.spawn_blocking(move || {
        app_state::gather_home(
            &paths,
            &updater,
            game,
            &game_dir,
            &clients,
            use_test_client,
            new_client,
        )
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

/// The launcher's paths for the game selected in the rail: its own Documents data folder (`Options.ini`,
/// Replays, `GeneralsOnlineData`). The legacy Zero Hour machinery (content updater, community patch, map
/// cache, `settings.json`) keeps using `Shared::paths`, which is Zero Hour's.
fn game_paths(shared: &Shared) -> AppPaths {
    shared.paths.for_game(shared.session.game)
}

/// Switches to the launcher home: loads launcher.json, shows the real facts and starts the 1 s
/// game-process timer.
/// Removes once what the replay player of earlier launchers left (`layout::old_replay_player_dir`),
/// on a worker thread: it can hold the downloaded legacy clients.
fn remove_old_replay_player(s: &Shared) {
    let paths = s.paths.clone();
    if !layout::old_replay_player_dir(&paths).exists() {
        return;
    }
    std::thread::spawn(move || match layout::remove_old_replay_player(&paths) {
        Ok(true) => log::info("Layout", "Removed the folder of the old replay player"),
        Ok(false) => {}
        Err(error) => log::error(
            "Layout",
            "Could not remove the old replay player folder",
            &error,
        ),
    });
}

/// Moves a client that launcher 2026.11.1 installed flat into the version layout before the home
/// reads it (`adopt`), unless the game runs.
fn adopt_old_install(s: &Shared) {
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
    generals_online_prototype::adopt::adopt_all(
        &s.paths,
        |game| s.session.folder(game),
        |game| generals_online_prototype::adopt::adopted_channel(saved, live.contains(&game)),
    );
}

/// Launcher start and after a channel change, a feed flip or an install, for the new client:
/// brings client.json `plugins` in line with the anti-cheat chosen in settings.json and EOS P2P
/// (`settings::client::sync_plugins`), unless the game runs.
/// A launcher update runs no install, so this replaces the old object form. Returns whether the
/// EOS plugin that Easy Anti-Cheat or EOS P2P needs is missing, so a Repair must bring it.
fn reconcile_client_plugins(s: &Shared) -> bool {
    let Some(launcher) = s
        .launcher
        .as_ref()
        .filter(|launcher| launcher.runs_new_client(&s.paths))
    else {
        return false;
    };
    client_plugins_at_start(&s.paths, &launcher.anticheat_folder(&s.paths), || {
        s.monitor.poll().running()
    })
}

/// Reruns [`reconcile_client_plugins`] when the client that Play runs may have changed.
/// `repair` is false after an install, so a release without the EOS plugin cannot loop repairs.
fn rerun_client_plugins(ui: &App, state: &State, repair: bool) {
    if reconcile_client_plugins(&state.borrow()) && repair {
        dispatch(ui, state, Event::PluginRepairNeeded);
    }
}

/// [`reconcile_client_plugins`] for the new client in `client`; `game_running` is asked only
/// before a write.
fn client_plugins_at_start(
    paths: &AppPaths,
    client: &std::path::Path,
    game_running: impl FnOnce() -> bool,
) -> bool {
    // No recorded choice (no install wrote settings.json): nothing to bring in line.
    let provider = GameSettingsFile::try_load(&paths.settings_json())
        .ok()
        .flatten()
        .map(|settings| settings.plugins.anticheat)
        .filter(|provider| !provider.trim().is_empty());
    if let Some(provider) = provider
        && !game_running()
    {
        let mut wrote = false;
        let outcome = save_client_json(&paths.client_json(), |path| {
            wrote = settings::client::sync_plugins(path, &provider)?;
            Ok(())
        });
        if outcome == ClientSave::Saved && wrote {
            log::info(
                "Settings",
                "Rewrote the client.json plugins from the chosen anti-cheat and EOS P2P",
            );
        }
    }
    let missing = eos_p2p_on(paths) && !anticheat::eos_plugin_installed(client);
    if missing {
        log::info(
            "Settings",
            "Easy Anti-Cheat or EOS P2P is on without the EOS plugin: repairing",
        );
    }
    missing
}

fn enter_launcher(ui: &App, state: &State) {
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
    remove_old_replay_player(&state.borrow());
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
        launcher.delivery = !s.updater.delivery.content_keys.is_empty();
        if launcher.delivery {
            launcher.new_on_live = delivery::read_live_games(&layout::live_feed_file(&s.paths));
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
    spawn_home_refresh(ui, state);
    spawn_feed_check(ui, state);
    // The home's anti-cheat row needs the service state too (the same check Options runs).
    spawn_eac_inspect(ui, state);
    restart_patch_watcher(ui, state);
    options_ui::spawn_patch_pack_install(state);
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
    // First process check, then the page starts: it loads the stats unless the game runs.
    let (monitor, runtime, minimum) = {
        let s = state.borrow();
        (
            s.monitor.clone(),
            s.runtime.clone(),
            s.updater.game_runtime.minimum_version.clone(),
        )
    };
    // The runtime is read with the first process check, so the home knows it from the start
    // (and the previous helper's report below can attach to it).
    let handle = runtime
        .spawn_blocking(move || (monitor.poll().running(), vcruntime::detect_system(&minimum)));
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let (running, runtime_status) = handle.await.unwrap_or((false, RuntimeStatus::Missing));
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
            apply_runtime_status(&ui, &shared, runtime_status);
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
            if let Some(runtime) = last.as_ref().and_then(|r| r.runtime.as_ref()) {
                let language = shared.borrow().session.language;
                let (line, is_error) = text::runtime_result_line(runtime, language);
                if !line.is_empty() {
                    shared.borrow_mut().runtime_message = Some((line, is_error));
                }
                if runtime.failure_message().is_some() {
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
            // A runtime-only run reports through the runtime step above, not as a failed update.
            if let Some(report) = last.filter(|r| !r.ok && !r.runtime_only) {
                let language = shared.borrow().session.language;
                let message = report
                    .message
                    .as_deref()
                    .map(|m| text::helper_failure_text(m, language))
                    .unwrap_or_default();
                dispatch(
                    &ui,
                    &shared,
                    Event::LastUpdateFailed {
                        message,
                        restored: report.restored,
                    },
                );
            }
        }
    });
}

/// Stops the running Community Patch watcher (if any) and starts one for the current patch
/// location. Every file event invalidates the detector's cache at once; 650 ms after the last
/// event the detection runs again off the UI thread and the home fact and the Content tab are
/// updated.
fn restart_patch_watcher(ui: &App, state: &State) {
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

fn enter_game_stage(shared: &mut Shared) {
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

/// After the Games step (S14, S17): finds the common problems of the chosen folders off the UI
/// thread (`app_state::find_common_fixes`: the folder access preview from the machine's `HKLM`
/// records, and the retail INI check of each chosen folder). The result is kept only while the chosen
/// folders are still the ones it was found for. An upgrade does nothing with the games (S3).
fn spawn_fix_check(ui: &App, state: &State) {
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

/// The anti-cheat picked in Options: settings.json `plugins.anticheat` (the legacy client, and
/// what the launcher reads back), whose failure is the error, then client.json
/// `plugins.anticheat` (the renamed client), whose outcome is the result (S7).
fn save_anticheat_provider(paths: &AppPaths, provider: &str) -> Result<ClientSave, SettingsError> {
    GameSettingsFile::update(&paths.settings_json(), |settings| {
        settings.plugins.anticheat = provider.to_owned();
    })?;
    Ok(save_client_json(&paths.client_json(), |path| {
        settings::client::save_client_anticheat(path, provider)
    }))
}

/// Options' anti-cheat pick of `provider` while the home shows `shown`. `None` when there is
/// nothing to save.
fn pick_anticheat(
    paths: &AppPaths,
    provider: &str,
    shown: &str,
    new_client: bool,
) -> Option<Result<ClientSave, SettingsError>> {
    // Play reads client.json and the start-up sync copies settings.json into it, so the new client
    // saves the shown provider again while either file disagrees.
    if provider.eq_ignore_ascii_case(shown)
        && (!new_client || anticheat_files_agree(paths, provider))
    {
        return None;
    }
    Some(save_anticheat_provider(paths, provider))
}

/// settings.json and client.json both record `provider` as the anti-cheat.
fn anticheat_files_agree(paths: &AppPaths, provider: &str) -> bool {
    let easy = settings::json::is_easy_anticheat_value(provider);
    let legacy = GameSettingsFile::try_load(&paths.settings_json())
        .ok()
        .flatten()
        .map(|settings| settings.plugins.anticheat)
        .filter(|recorded| !recorded.trim().is_empty());
    legacy.is_some_and(|recorded| settings::json::is_easy_anticheat_value(&recorded) == easy)
        && settings::json::is_easy_anticheat_value(&settings::client::read_client_anticheat(
            &paths.client_json(),
        )) == easy
}

/// How an Options save to client.json ended (S7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientSave {
    Saved,
    /// A newer game version's file, left alone.
    Newer,
    Failed,
}

/// Runs an Options save on client.json: a damaged file is kept as client.json.bak first and a
/// fresh one written, a newer game's file is left alone (S7). Problems are logged.
fn save_client_json(
    path: &std::path::Path,
    save: impl FnOnce(&std::path::Path) -> std::io::Result<()>,
) -> ClientSave {
    use settings::client::ClientJsonState;
    match settings::client::prepare_for_edit(path) {
        Ok(ClientJsonState::Ready) => {}
        Ok(ClientJsonState::BackedUp(backup)) => log::info(
            "Settings",
            &format!(
                "client.json could not be read; kept it as {} and wrote a new one",
                backup.display()
            ),
        ),
        Ok(ClientJsonState::Newer) => {
            log::info(
                "Settings",
                "client.json belongs to a newer game version; left it unchanged",
            );
            return ClientSave::Newer;
        }
        Err(error) => {
            log::error("Settings", "Could not check client.json", &error);
            return ClientSave::Failed;
        }
    }
    match save(path) {
        Ok(()) => ClientSave::Saved,
        Err(error) => {
            log::error("Settings", "Could not save to client.json", &error);
            ClientSave::Failed
        }
    }
}

/// The line under Options › Anti-cheat after a client.json save; empty once it saved.
fn client_save_message(outcome: ClientSave, language: Language) -> &'static str {
    match outcome {
        ClientSave::Saved => "",
        ClientSave::Newer => tr!(
            language,
            "A newer game version manages these settings. Update the launcher to change them here."
        ),
        ClientSave::Failed => tr!(
            language,
            "Couldn't save this setting. Check the launcher log for details."
        ),
    }
}

/// The anti-cheat step: the provider of an earlier install's settings.json preselects its card.
fn enter_anticheat_stage(shared: &mut Shared) {
    preselect_anticheat(&mut shared.session, &shared.paths);
}

fn preselect_anticheat(session: &mut Session, paths: &AppPaths) {
    let configured = GameSettingsFile::try_load(&paths.settings_json())
        .ok()
        .flatten()
        .map(|settings| settings.plugins.anticheat);
    session.preselect_anticheat(configured.as_deref());
}

/// The old launchers' folders and uninstall entries: the sandbox's stand-ins (and no registry)
/// under `--data-dir`, which never reads or changes the real machine's.
fn legacy_machine(paths: &AppPaths) -> (legacy::Folders, Box<dyn legacy::Registry + Send + Sync>) {
    match paths.override_root() {
        Some(root) => (legacy::Folders::sandbox(root), Box::new(legacy::NoRegistry)),
        None => (legacy::Folders::system(), Box::new(legacy::SystemRegistry)),
    }
}

/// First run: an old Generals Online install turns onboarding into the upgrade (Welcome ›
/// Upgrade, LAUNCHER_LIFECYCLE §2.2). The detected Zero Hour folders are looked at for the old
/// launcher's files (read-only); a sandbox looks only at its own saved folder. The old launcher's
/// anti-cheat choice (settings.json) carries over.
fn check_old_install(session: &mut Session, paths: &AppPaths, updater: &UpdaterSettings) {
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
fn read_setup_ui(ui: &App, session: &mut Session) {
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

/// The Ready step: whether the Visual C++ runtime is already installed (a few registry reads;
/// read-only).
fn enter_ready_stage(shared: &mut Shared) {
    let status = vcruntime::detect_system(&shared.updater.game_runtime.minimum_version);
    shared.session.runtime_installed = !status.needs_install();
}

/// The installed launcher has this version but is another build of it (a rebuilt or repaired
/// copy): asks whether to open the installed one or replace it with this one. `None`: Cancel.
fn ask_other_build() -> Option<role::Role> {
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

/// How many background pictures each game has.
const BACKGROUNDS: u64 = 3;

/// A different number at every start: the clock in nanoseconds mixed with the process id.
fn clock_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);
    nanos ^ (u64::from(std::process::id()) << 17)
}

/// The background picture of Zero Hour and of Generals for this start: any of the three, and never
/// the same one for both games.
fn pick_backgrounds(seed: u64) -> (i32, i32) {
    // A splitmix step, so near seeds give unrelated numbers.
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let zero_hour = z % BACKGROUNDS;
    let generals = (zero_hour + 1 + (z / BACKGROUNDS) % (BACKGROUNDS - 1)) % BACKGROUNDS;
    (zero_hour as i32, generals as i32)
}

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

/// What a start of the exe is, by its arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// The elevated update or setup helper (spec 4.5): no window.
    Helper,
    /// `--uninstall` (LAUNCHER_LIFECYCLE §7): unelevated, no launcher window.
    Uninstall,
    /// `--replace-launcher` (LAUNCHER_LIFECYCLE §6): the staged new launcher puts itself in place
    /// of the installed one; unelevated, no window.
    ReplaceLauncher,
    /// The launcher.
    Launcher,
}

fn mode(args: &[OsString]) -> Mode {
    if helper::is_helper_invocation(args) {
        Mode::Helper
    } else if uninstall::is_invocation(args) {
        Mode::Uninstall
    } else if selfupdate::is_replace_invocation(args) {
        Mode::ReplaceLauncher
    } else {
        Mode::Launcher
    }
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

/// The launcher may write to LocalAppData from now on (the player confirmed Install, or it is
/// installed): the session log goes to its file and the instance record is written.
fn confirm_local_data(paths: &AppPaths) {
    log::init(&paths.logs_dir());
    single_instance::record();
}

fn run() -> Result<(), String> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let cli = parse_cli(args.clone())?;
    let paths = match &cli.data_dir {
        Some(dir) => AppPaths::with_data_dir(dir),
        None => AppPaths::system(),
    };
    // Nothing lands in LocalAppData before the player confirms Install: the log stays in memory
    // and the instance record waits until `confirm_local_data`.
    install_panic_hook(&paths);
    // One launcher at a time per data root: a second start brings the running launcher's window
    // to the front and exits (`single_instance`, which also explains the hand-offs).
    if single_instance::claim(&paths) == single_instance::Claim::Running {
        return Ok(());
    }
    // The replaced exe and the staged copy of the last launcher update (LAUNCHER_LIFECYCLE §6);
    // an interrupted replacement's `.old` is put back first.
    selfupdate::clean_up(&paths);
    // Every start ends in the one installed copy (LAUNCHER_LIFECYCLE §2.1 step 1, `role`). A
    // `--data-dir` sandbox never reads the real uninstall entry.
    let running = std::env::current_exe().unwrap_or_default();
    let facts = role::facts(&paths, &running, &uninstall::RegistryEntry);
    // An installed launcher logs to its file at once, also when this copy hands over and exits.
    if facts.installed {
        log::init(&paths.logs_dir());
    }
    let mut role = role::decide(&facts);
    log::info("Startup", &format!("Start-up role: {role:?}"));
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
    // Once installed: retire the old C# launcher (its folder, shortcuts and uninstall entry) and
    // carry its Documents launcher.json over to LocalAppData. While setup runs both wait for
    // Install (LAUNCHER_LIFECYCLE §2.3). A `--data-dir` sandbox never touches the real machine.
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
    if session.stage == Stage::Welcome && !app_state::setup_completed(&paths) {
        check_old_install(&mut session, &paths, &updater);
    }
    log::info("Startup", &format!("Starting in {:?}", session.stage));

    window_ui::apply_ui_scale();
    let renderer = select_renderer();
    let ui = App::new().map_err(|e| e.to_string())?;
    let (zero_hour_art, generals_art) = pick_backgrounds(clock_seed());
    ui.set_zero_hour_art(zero_hour_art);
    ui.set_generals_art(generals_art);
    session.language.select_for_slint();
    ui.global::<Render>().set_gpu(renderer != "software");
    install_fps_counter(&ui);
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
    let updates = create_update_client(&paths, &updater).map(Arc::new);
    let locations = EacLocations::system(paths.local_root());
    let mut eac = EacService::new(
        Arc::new(SystemEacRunner),
        locations.clone(),
        paths.pending_restart(),
        updater.easy_anticheat.product_id.clone(),
    )
    // An elevated setup that is not the installed service runs from a staging folder here,
    // never from the game folder (LAUNCHER_LIFECYCLE §4.1 rule 2).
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
    // Spec 9.1: the map cache is checked at startup, before the window is shown, once setup was
    // confirmed; during setup Play repairs it before the first launch.
    if confirmed {
        mapcache::repair_automatically(
            paths.documents_data(),
            process::is_game_running(table.as_ref()),
        );
    }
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
    let start_in_launcher = session.stage == Stage::Launcher;
    let state: State = Rc::new(RefCell::new(Shared {
        paths,
        updater,
        session,
        game_args: cli.game_args,
        launcher: None,
        monitor: Arc::new(GameMonitor::new(table.clone())),
        table,
        runtime: runtime.handle().clone(),
        stats,
        eac,
        page: MainPage::default(),
        options: options_ui::OptionsState::new(patch),
        prefs: prefs_ui::PrefsState::new(),
        home: None,
        home_error: None,
        live_release: None,
        eac_status: None,
        eac_busy: false,
        eac_message: None,
        runtime_status: None,
        runtime_message: None,
        poll_in_flight: Arc::new(AtomicBool::new(false)),
        timers: Vec::new(),
        updates,
        manifest: None,
        update_cancel: None,
        kept_staging: None,
        last_result,
        auto_launch: false,
        patch_watcher: None,
        open_watch: process::OpenStateWatch::default(),
        starting: None,
        stop_asked: None,
        stopped: None,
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
        move |drop| {
            drop_weak
                .upgrade()
                .is_some_and(|ui| library_ui::file_drop(&ui, &drop_shared, drop))
        },
        move || {
            let s = task_shared.borrow();
            running_tasks(s.game_install.as_ref(), s.client_move.as_deref())
        },
        move || {
            let s = stopping_shared.borrow();
            s.update_cancel.is_some() || s.install_cancel.is_some()
        },
        move || record_running_tasks(&stop_shared.borrow()),
    );
    wire_setup(&ui, &state);
    wire_launcher(&ui, &state);
    options_ui::wire(&ui, &state);
    options_ui::wire_components(&ui, &state);
    library_ui::wire(&ui, &state);
    mods_ui::wire(&ui, &state);
    prefs_ui::wire(&ui, &state);
    prefs_ui::wire_reconcile(&ui, &state);
    let result = ui.run().map_err(|e| e.to_string());
    if let Err(error) = &result
        && renderer != "software"
    {
        // The GPU surface can fail only once the window is shown: start again on software.
        log::warning(
            "Renderer",
            &format!("The {renderer} renderer failed ({error}); restarting on software"),
        );
        runtime.shutdown_background();
        return relaunch_with_software(error);
    }
    // Do not wait for a slow request or setup check on exit.
    runtime.shutdown_background();
    result
}

/// Environment variable that forces a renderer (`femtovg-wgpu` or `software`) for troubleshooting.
const RENDERER_ENV: &str = "GO_LAUNCHER_RENDERER";
/// Environment variable that logs the average frame rate every two seconds when set to `1`.
const FPS_ENV: &str = "GO_LAUNCHER_FPS";

/// The renderers to try, in order. Before Windows 10 there is no Direct3D 12, so wgpu falls to
/// OpenGL, which can start and then never present a frame (seen on Windows 7): the window keeps
/// its first frame and nothing animates. Those systems use software unless the GPU is forced.
fn renderer_candidates(forced: Option<&str>, windows_10: bool) -> &'static [&'static str] {
    match forced {
        Some("software") => &["software"],
        Some("femtovg-wgpu") => &["femtovg-wgpu", "software"],
        _ if !windows_10 => &["software"],
        _ => &["femtovg-wgpu", "software"],
    }
}

/// Picks the first renderer that initialises: FemtoVG on wgpu first, software last.
/// Returns the name of the renderer that is active.
fn select_renderer() -> &'static str {
    let forced = std::env::var(RENDERER_ENV).ok().map(|v| v.to_lowercase());
    let windows_10 = !cfg!(windows)
        || generals_online_prototype::diagnostics::system::windows_version().at_least_windows_10();
    let candidates = renderer_candidates(forced.as_deref(), windows_10);
    if !windows_10 && forced.is_none() {
        log::info(
            "Renderer",
            "Windows older than 10: using the software renderer",
        );
    }
    for name in candidates {
        match slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name((*name).into())
            .with_winit_window_attributes_hook(window_ui::window_attributes)
            .select()
        {
            Ok(()) => {
                log::info("Renderer", &format!("Using the {name} renderer"));
                return name;
            }
            Err(error) => log::warning(
                "Renderer",
                &format!("The {name} renderer is unavailable: {error}"),
            ),
        }
    }
    // Reached only when even software failed; App::new reports the real error.
    "software"
}

fn relaunch_with_software(error: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // The new process is the launcher of this data root now (`single_instance`).
    single_instance::release();
    std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(RENDERER_ENV, "software")
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("{error}; could not restart on software: {e}"))
}

/// Counts frames and logs the average rate every two seconds, with the longest frame interval
/// and how many intervals exceeded 1.5x the average (a dropped frame at any refresh rate).
struct FpsMeter {
    since: std::time::Instant,
    last: std::time::Instant,
    intervals: Vec<Duration>,
    source: &'static str,
}

impl FpsMeter {
    fn new(source: &'static str) -> Self {
        let now = std::time::Instant::now();
        Self {
            since: now,
            last: now,
            intervals: Vec::new(),
            source,
        }
    }

    fn frame(&mut self) {
        let now = std::time::Instant::now();
        self.intervals.push(now - self.last);
        self.last = now;
        let elapsed = now - self.since;
        if elapsed >= Duration::from_secs(2) {
            let frames = self.intervals.len() as u32;
            let average = elapsed / frames;
            let longest = self.intervals.iter().max().copied().unwrap_or_default();
            let dropped = self
                .intervals
                .iter()
                .filter(|interval| **interval * 2 > average * 3)
                .count();
            log::info(
                "Renderer",
                &format!(
                    "{:.1} fps, longest frame {:.1} ms, {dropped} over 1.5x average ({})",
                    f64::from(frames) / elapsed.as_secs_f64(),
                    longest.as_secs_f64() * 1000.0,
                    self.source
                ),
            );
            self.since = now;
            self.intervals.clear();
        }
    }
}

/// Opt-in (`GO_LAUNCHER_FPS=1`): logs the frame rate every two seconds. Counts presented frames
/// where the renderer reports them (wgpu). The software renderer does not, so it falls back to
/// the animation clock, which keeps the event loop busy: CPU use measured with that fallback is
/// inflated.
fn install_fps_counter(ui: &App) {
    if std::env::var(FPS_ENV).as_deref() != Ok("1") {
        return;
    }
    let mut presented = FpsMeter::new("presented frames");
    let reported = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = reported.clone();
    let notifier = ui.window().set_rendering_notifier(move |state, _| {
        if matches!(state, slint::RenderingState::AfterRendering) {
            seen.set(true);
            presented.frame();
        }
    });
    if notifier.is_err() {
        log::info(
            "Renderer",
            "No rendering notifier: counting the animation clock",
        );
    }
    // Fall back to the animation clock only when no frame was reported shortly after start.
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_secs(1), move || {
        let Some(ui) = weak.upgrade() else { return };
        if !reported.get() {
            let mut meter = FpsMeter::new("animation clock");
            ui.set_fps_probe(true);
            ui.on_frame(move || meter.frame());
        }
    });
}

/// Switches the UI language everywhere at once: the Slint `@tr` texts, the texts the Rust side
/// pushed into properties and, in the launcher, the home, Options and Troubleshooting. The choice
/// is saved right away once the launcher is running (setup saves it with "Finish setup").
fn change_language(ui: &App, state: &State, language: Language) {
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
        // The pills, facts and the anti-cheat text come from the home data; read it again.
        spawn_home_refresh(ui, state);
    }
}

fn wire_setup(ui: &App, state: &State) {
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

    // Games step: the missing game's box and "Change folder…" open the folder dialog.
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

    // Install (the callback keeps its prototype name `create-profile`): the Installing screen,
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

    // Couldn't install: Try again runs the same plan again (the same single prompt).
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_retry_install(move || {
        if let Some(ui) = weak.upgrade() {
            start_install(&ui, &shared);
        }
    });

    // Installing: Cancel stops before the next item.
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
fn start_install(ui: &App, state: &State) {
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
            uninstall_entry: generals_online_prototype::uninstall::entry_store(&s.paths),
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
                let item = s
                    .install_plan
                    .as_ref()
                    .and_then(|plan| plan.steps.get(line))
                    .map(|&step| text::ready_line(step, None, language).0)
                    .unwrap_or_default();
                s.install_error = text::install_failure(&item, &message, language);
                s.session.stage = Stage::Declined;
            }
            Ok(install::Outcome::Cancelled { .. }) => {
                log::info("Setup", "Install cancelled");
                s.session.stage = Stage::Ready;
            }
            Err(error) => {
                log::warning("Setup", &format!("The install task failed: {error}"));
                s.install_error = text::install_failure("", &error.to_string(), language);
                s.session.stage = Stage::Declined;
            }
        }
        refresh(&ui, &s);
    });
}

fn wire_launcher(ui: &App, state: &State) {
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
        let (secondary, enabled) = page_for_game(&shared.borrow()).secondary();
        if !enabled {
            return;
        }
        match secondary {
            Secondary::PlayOffline | Secondary::PlayAnyway => launch_game(&ui, &shared),
            Secondary::Cancel => dispatch(&ui, &shared, Event::CancelRequested),
            Secondary::None => {}
        }
    });

    let shared = state.clone();
    ui.on_open_patch_notes(move || {
        let url = shared
            .borrow()
            .page
            .patch_notes
            .as_ref()
            .map(|n| n.url.clone());
        if let Some(url) = url
            && let Err(error) = shell::open_url(&url)
        {
            log::warning(
                "Launcher",
                &format!("Could not open the patch notes: {error}"),
            );
        }
    });

    // Setup's links: 0 the Code of Conduct, 1 the Privacy Policy (`legal_pages` of the
    // configuration).
    let shared = state.clone();
    ui.on_open_agreement(move |index| {
        let pages = shared.borrow().updater.legal_pages.clone();
        let url = if index == 0 {
            pages.conduct_url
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

    // Options > Troubleshooting > Repair installation: back to the home, where the progress shows.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Diagnostics>().on_repair_installation(move || {
        let Some(ui) = weak.upgrade() else { return };
        let allowed = {
            let s = shared.borrow();
            repair_installation_allowed(&s.page, play_client(&s).as_ref(), s.client_move.is_some())
        };
        if !allowed {
            let language = shared.borrow().session.language;
            let d = ui.global::<Diagnostics>();
            d.set_install_repair_message(set_text(text::repair_unavailable_text(language)));
            d.set_install_repair_message_error(true);
            return;
        }
        ui.global::<Diagnostics>()
            .set_install_repair_message(SharedString::default());
        ui.set_launcher_view(0);
        dispatch(&ui, &shared, Event::RepairRequested);
    });

    // Options > Troubleshooting > Visual C++ runtime: Install (missing, outdated) or Repair
    // (present). Back to the home, where the progress shows.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<Diagnostics>().on_install_runtime(move || {
        let Some(ui) = weak.upgrade() else { return };
        let (status, options_enabled, language) = {
            let s = shared.borrow();
            (
                s.runtime_status,
                s.page.options_enabled() && s.launcher.is_some(),
                s.session.language,
            )
        };
        let Some(status) = status else { return };
        if !options_enabled {
            shared.borrow_mut().runtime_message =
                Some((text::runtime_unavailable_text(language).to_owned(), true));
            apply_runtime(&ui, &shared.borrow());
            return;
        }
        let action = if status.needs_install() {
            RuntimeAction::Install
        } else {
            RuntimeAction::Repair
        };
        ui.set_launcher_view(0);
        dispatch(&ui, &shared, Event::RuntimeInstallRequested(action));
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_options_opened(move || {
        if let Some(ui) = weak.upgrade() {
            reconcile_now(&ui, &shared, reconcile::Trigger::OptionsOpened);
            // The client.json message of an earlier visit (S7) does not carry over.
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
            spawn_eac_install(&ui, &shared);
        }
    });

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
            spawn_home_refresh(&ui, &shared);
            spawn_eac_inspect(&ui, &shared);
        }
    });

    // Options > Content & plugins: the anti-cheat provider, written to settings.json at once.
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<ContentInfo>()
        .on_anticheat_selected(move |index| {
            let Some(ui) = weak.upgrade() else { return };
            let (provider, shown, new_client, paths, language) = {
                let s = shared.borrow();
                let Some(home) = &s.home else { return };
                let Some(provider) = usize::try_from(index)
                    .ok()
                    .and_then(|i| home.anticheat_installed.get(i).copied())
                else {
                    return;
                };
                let new_client = s
                    .launcher
                    .as_ref()
                    .is_some_and(|launcher| launcher.runs_new_client(&s.paths));
                (
                    provider,
                    home.anticheat_provider.clone(),
                    new_client,
                    s.paths.clone(),
                    s.session.language,
                )
            };
            let Some(saved) = pick_anticheat(&paths, provider, &shown, new_client) else {
                return;
            };
            match saved {
                Ok(outcome) => {
                    log::info("Settings", &format!("Anti-cheat provider: {provider}"));
                    ui.global::<ContentInfo>()
                        .set_anticheat_message(client_save_message(outcome, language).into());
                }
                Err(error) => {
                    log::error("Settings", "Could not save the anti-cheat provider", &error)
                }
            }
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

    // Options > Content & plugins: EOS P2P, written to client.json at once. Turning it on without
    // the EOS plugin installs it through Repair, like the Repair installation button (S5).
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.global::<ContentInfo>().on_eos_p2p_toggled(move |on| {
        let Some(ui) = weak.upgrade() else { return };
        let (client_json, plugin_installed, options_enabled, language) = {
            let s = shared.borrow();
            let Some(home) = &s.home else { return };
            (
                s.paths.client_json(),
                home.eos_plugin_installed,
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
            ui.global::<Diagnostics>()
                .set_install_repair_message(SharedString::default());
            ui.set_launcher_view(0);
            dispatch(&ui, &shared, Event::RepairRequested);
        } else {
            spawn_home_refresh(&ui, &shared);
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
        // The other client may use another Easy Anti-Cheat launcher.
        spawn_home_refresh(&ui, &shared);
    });
}

/// Easy Anti-Cheat can protect the launch of the client of the rail: its own product is installed
/// in the service. Until that is known, the service being there at all counts, as it did before
/// the two clients had their own products.
fn eac_ready(shared: &Shared) -> bool {
    match shared.eac_status {
        Some(EacStatus::Installed) => true,
        Some(EacStatus::NotInstalled | EacStatus::NotInstalledNoSetup) => false,
        _ => EacLocations::service_setup().is_some(),
    }
}

/// Every game start waits for the page, the anti-cheat setup and a client install or repair,
/// which move files the game reads.
fn launch_open(shared: &Shared) -> bool {
    page_for_game(shared).can_play()
        && !shared.eac_busy
        && shared.client_move.is_none()
        && !shared
            .game_install
            .as_ref()
            .is_some_and(|install| install.running)
}

/// Folder changes wait while a game runs, a client install runs or the client folder moves.
fn folders_locked(s: &Shared) -> bool {
    s.page.game_running
        || s.client_move.is_some()
        || s.game_install
            .as_ref()
            .is_some_and(|install| install.running)
}

fn apply_folders(ui: &App, s: &Shared) {
    let folders = ui.global::<Folders>();
    folders.set_client_dir(set_text(
        s.paths.client_root().to_string_lossy().into_owned(),
    ));
    folders.set_locked(folders_locked(s));
    folders.set_moving(s.client_move.is_some());
}

/// The retail folders the client folder must stay out of: the ones setup and the launcher know.
fn retail_folders(s: &Shared) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = [app_state::Game::ZeroHour, app_state::Game::Generals]
        .into_iter()
        .filter_map(|game| s.session.folder(game))
        .collect();
    if let Some(launcher) = &s.launcher {
        folders.push(launcher.game_dir.clone());
        folders.push(launcher.generals_dir.clone());
    }
    folders.retain(|folder| !folder.as_os_str().is_empty());
    folders
}

/// Settings and the setup Games step: "game" and "generals" change a retail folder with the
/// validation of setup, "client" moves the Generals Online client folder (S4).
fn change_folder(ui: &App, state: &State, kind: &str) {
    let game = match kind {
        "client" => None,
        "game" => Some(app_state::Game::ZeroHour),
        _ => Some(app_state::Game::Generals),
    };
    let (language, current) = {
        let s = state.borrow();
        if folders_locked(&s) {
            return;
        }
        let current = match game {
            None => Some(s.paths.client_root().to_path_buf()),
            Some(game) => s.session.folder(game),
        };
        (s.session.language, current)
    };
    let title = game.map_or_else(
        || text::client_folder_title(language),
        |game| text::locate_title(game, language),
    );
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some(current) = current.filter(|folder| folder.is_dir()) {
        dialog = dialog.set_directory(current);
    }
    let Some(picked) = dialog.pick_folder() else {
        return;
    };
    let raw = picked.to_string_lossy().into_owned();
    ui.global::<Folders>().set_error(SharedString::default());
    match game {
        Some(game) => change_retail_folder(ui, state, game, &raw),
        None => move_client_folder(ui, state, raw),
    }
}

fn change_retail_folder(ui: &App, state: &State, game: app_state::Game, raw: &str) {
    let changed = {
        let mut s = state.borrow_mut();
        let s = &mut *s;
        let language = s.session.language;
        let saved = app_state::validate_setup_game(game, raw)
            .map_err(|error| text::validation_text(error, language).to_owned())
            .and_then(|real| {
                app_state::save_retail_folder(&s.paths, game, raw, &real)
                    .map(|()| real)
                    .map_err(|error| text::save_failed_text(&error, language))
            });
        let changed = saved.is_ok();
        match saved {
            Ok(real) => {
                log::info(
                    "Game",
                    &format!("The {game:?} folder is now {}", real.display()),
                );
                match game {
                    app_state::Game::ZeroHour => {
                        s.session.game_directory = real.to_string_lossy().into_owned();
                        if let Some(launcher) = s.launcher.as_mut() {
                            launcher.game_dir = real;
                        }
                        ui.set_game_path(set_text(s.session.game_directory.clone()));
                    }
                    app_state::Game::Generals => {
                        s.session.generals.picked = Some(real.clone());
                        if let Some(launcher) = s.launcher.as_mut() {
                            launcher.generals_dir = real;
                        }
                    }
                }
            }
            Err(message) => ui.global::<Folders>().set_error(set_text(message)),
        }
        options_ui::apply_content(ui, s);
        changed
    };
    if changed {
        game_folder_changed(ui, state);
    } else {
        spawn_home_refresh(ui, state);
    }
}

/// A retail folder changed: the legacy check and its recovery, the anti-cheat setup and the home
/// facts are read again for it.
fn game_folder_changed(ui: &App, state: &State) {
    dispatch(ui, state, Event::GameFolderChanged);
    spawn_eac_inspect(ui, state);
    spawn_home_refresh(ui, state);
}

/// Follows the link of the rail game's folder before a start (S3) and returns whether the start
/// may go on. A start into a new folder waits while its legacy check runs.
fn follow_folder_link(ui: &App, state: &State) -> bool {
    let relinked = relink_game_folder(&mut state.borrow_mut());
    match relinked {
        Ok(false) => true,
        Ok(true) => {
            game_folder_changed(ui, state);
            let s = state.borrow();
            let open = launch_open(&s) && page_for_game(&s).update != Update::Checking;
            if !open {
                apply_home_view(ui, &s);
            }
            open
        }
        Err(()) => {
            apply_home_view(ui, &state.borrow());
            false
        }
    }
}

/// Moves the client folder off the UI thread, because it copies every installed version.
fn move_client_folder(ui: &App, state: &State, raw: String) {
    let (paths, retail, game_running, runtime) = {
        let mut s = state.borrow_mut();
        s.client_move = Some(raw.clone());
        apply_page(ui, &s);
        (
            s.paths.clone(),
            retail_folders(&s),
            s.page.game_running,
            s.runtime.clone(),
        )
    };
    let handle = runtime.spawn_blocking(move || {
        let retail: Vec<&std::path::Path> = retail.iter().map(PathBuf::as_path).collect();
        client_folder::move_to(&paths, &raw, &retail, game_running)
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let result = handle.await.unwrap_or_else(|error| {
            Err(client_folder::MoveError::Failed(std::io::Error::other(
                error,
            )))
        });
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = shared.borrow_mut();
            s.client_move = None;
            match result {
                Ok(paths) => {
                    log::info(
                        "Layout",
                        &format!("The client folder is now {}", paths.client_root().display()),
                    );
                    s.paths = paths;
                }
                Err(error) => {
                    log::warning(
                        "Layout",
                        &format!("The client folder did not move: {error:?}"),
                    );
                    let message = text::client_folder_error_text(&error, s.session.language);
                    ui.global::<Folders>().set_error(set_text(message));
                }
            }
            apply_page(&ui, &s);
            options_ui::apply_content(&ui, &s);
        }
        // A plugin repair asked for during the move did not run.
        rerun_client_plugins(&ui, &shared, true);
        spawn_home_refresh(&ui, &shared);
    });
}

/// The client install and the client folder move that run now, as the next launcher resumes them.
fn running_tasks(install: Option<&GameInstall>, client_move: Option<&str>) -> Vec<Task> {
    let install = install
        .filter(|install| install.running)
        .map(|install| Task::ClientInstall { game: install.game });
    let folder_move = client_move.map(|folder| Task::ClientFolderMove {
        folder: folder.to_owned(),
    });
    install.into_iter().chain(folder_move).collect()
}

/// Records the running tasks right before the launcher closes for its self-update (S23), so the
/// update never waits for them and the next launcher runs them again.
fn record_running_tasks(s: &Shared) {
    let tasks = running_tasks(s.game_install.as_ref(), s.client_move.as_deref());
    match resume::record(&s.paths.resume_journal(), &tasks) {
        Ok(()) if !tasks.is_empty() => {
            log::info(
                "Startup",
                &format!("Recorded {tasks:?} for the next launcher"),
            );
        }
        Ok(()) => {}
        Err(error) => log::error("Startup", "Could not record the running tasks", &error),
    }
}

/// Runs the tasks the previous launcher stopped for its self-update again. An install continues
/// from the files and the partial download it left.
fn resume_tasks(ui: &App, state: &State) {
    let tasks = resume::take(&state.borrow().paths.resume_journal());
    for task in tasks {
        log::info(
            "Startup",
            &format!("Resuming {task:?} after the launcher update"),
        );
        match task {
            Task::ClientFolderMove { folder } => move_client_folder(ui, state, folder),
            Task::ClientInstall { game } => {
                let rail = state
                    .borrow()
                    .launcher
                    .as_ref()
                    .map(|launcher| launcher.game);
                // shortcut: only the game on the rail resumes, which is the one the install ran for
                // unless the player switched games and updated the launcher in the same session.
                if rail == Some(game) {
                    spawn_game_install(ui, state);
                }
            }
        }
    }
}

/// Follows the link of the rail game's folder before a launch (S3). Returns whether the folder
/// moved to a new target, or `Err` with the home error set when the link no longer leads to the
/// game.
fn relink_game_folder(s: &mut Shared) -> Result<bool, ()> {
    if !launch_open(s) {
        return Ok(false);
    }
    let language = s.session.language;
    let Some(launcher) = s.launcher.as_mut() else {
        return Ok(false);
    };
    let game = launcher.game;
    match app_state::relink_folder(&s.paths, game, launcher.retail_dir()) {
        Ok(None) => Ok(false),
        Ok(Some(real)) => {
            log::info(
                "Game",
                &format!("The game folder link now leads to {}", real.display()),
            );
            match game {
                app_state::Game::ZeroHour => {
                    s.session.game_directory = real.to_string_lossy().into_owned();
                    launcher.game_dir = real;
                }
                app_state::Game::Generals => {
                    s.session.generals.picked = Some(real.clone());
                    launcher.generals_dir = real;
                }
            }
            Ok(true)
        }
        Err(error) => {
            log::warning(
                "Game",
                "The game folder link no longer leads to the game: not starting",
            );
            s.home_error = Some(text::HomeError::folder(error, language));
            Err(())
        }
    }
}

/// Starts the game (Play, Play offline, Play anyway).
/// A Play click: it waits for a running update check of the new client, for a short time budget,
/// then starts the game or the update found first (`after_client_check`).
fn launch_game(ui: &App, shared: &State) {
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

fn start_game(ui: &App, shared: &State) {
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
    let outcome = {
        let s = shared.borrow();
        let language = s.session.language;
        let Some(launcher) = &s.launcher else { return };
        // The legacy cleanup moves files of the game folder: Play waits for it. So does the
        // anti-cheat setup, which must have exited before the game starts.
        if !launch_open(&s) {
            return;
        }
        // Spec 9.1: the map cache is checked before every launch (the game is not running here).
        mapcache::repair_automatically(s.paths.documents_data(), false);
        // Compatibility settings of the game exes make Easy Anti-Cheat fail to start them.
        compat_flags::clean_current_user(&s.paths, launcher.game, launcher.retail_dir());
        // Offline (server unavailable) launches without Easy Anti-Cheat (spec 13.5). The client
        // of the game folder starts when one is installed, else the legacy client.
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
            .and_then(|plan| s.monitor.launch(&plan, &SystemSpawner));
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

/// What a click on the home's button or line link does.
fn home_action(ui: &App, shared: &State, action: text::HomeAction) {
    use text::HomeAction;
    match action {
        HomeAction::Primary => press_primary(ui, shared),
        HomeAction::Play => launch_game(ui, shared),
        HomeAction::Repair => dispatch(ui, shared, Event::RepairRequested),
        HomeAction::InstallAnticheat => spawn_eac_install(ui, shared),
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
            let (table, runtime) = {
                let mut s = shared.borrow_mut();
                s.stop_asked = None;
                s.stopped = Some(Instant::now());
                (s.table.clone(), s.runtime.clone())
            };
            apply_home_view(ui, &shared.borrow());
            // The next process polls see the game gone and end the session.
            runtime.spawn_blocking(move || {
                for game in table.processes().unwrap_or_default() {
                    if process::is_game_process_name(&game.name)
                        && let Err(error) = process::terminate(game.pid, Duration::from_secs(5))
                    {
                        log::error("Game", &format!("Could not stop {}", game.name), &error);
                    }
                }
            });
        }
    }
}

/// The home's button: the action the view gives it (Play, Update, Retry update, Restore, Install
/// game runtime, or the fix a problem turned it into).
fn press_button(ui: &App, shared: &State) {
    let view = home_view(&shared.borrow());
    if view.primary_enabled {
        home_action(ui, shared, view.action);
    }
}

/// The page's primary step (Play, Update, Retry update, Restore, Install game runtime, the
/// launcher update, Install of a new client).
fn press_primary(ui: &App, shared: &State) {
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
    let (primary, enabled) = page_for_game(&shared.borrow()).primary();
    if !enabled {
        return;
    }
    // The anti-cheat setup holds the primary button off while it runs and after it failed.
    if !home_view(&shared.borrow()).primary_enabled {
        return;
    }
    match primary {
        Primary::Play | Primary::PlayOffline => launch_game(ui, shared),
        Primary::Update | Primary::Retry => dispatch(ui, shared, Event::UpdateRequested),
        Primary::Restore => dispatch(ui, shared, Event::RecoveryRequested),
        // The repair sets the unusable journal aside (`spawn_update`).
        Primary::RepairGame => dispatch(ui, shared, Event::RepairRequested),
        Primary::InstallRuntime => dispatch(
            ui,
            shared,
            Event::RuntimeInstallRequested(RuntimeAction::Install),
        ),
        Primary::Busy => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S23: a running client install and a client folder move are recorded for the launcher
    /// that replaces this one, a failed install that no longer runs is not.
    #[test]
    fn the_running_install_and_folder_move_are_recorded_for_the_next_launcher() {
        let install = |running| GameInstall {
            game: app_state::Game::Generals,
            running,
            done: 0,
            total: 0,
            cancel: Cancel::new(),
            failure: None,
        };
        assert_eq!(
            running_tasks(Some(&install(true)), Some(r"D:\genonline")),
            [
                Task::ClientInstall {
                    game: app_state::Game::Generals
                },
                Task::ClientFolderMove {
                    folder: r"D:\genonline".to_owned()
                },
            ]
        );
        assert!(running_tasks(Some(&install(false)), None).is_empty());
        assert!(running_tasks(None, None).is_empty());
    }

    /// S22: Repair installation is greyed out whenever a click would do nothing: no client for
    /// the game and channel, a running game, a client folder move or a pending launcher update.
    #[test]
    fn repair_installation_is_offered_only_when_it_can_start() {
        use app_state::PlayClient;
        use generals_online_prototype::main_page::LauncherUpdate;
        let new = PlayClient::New(PathBuf::from("client"));
        let mut page = MainPage {
            launcher: LauncherUpdate::UpToDate,
            ..MainPage::default()
        };
        assert!(repair_installation_allowed(&page, Some(&new), false));
        assert!(repair_installation_allowed(
            &page,
            Some(&PlayClient::Legacy),
            false
        ));
        assert!(!repair_installation_allowed(&page, None, false));
        assert!(!repair_installation_allowed(&page, Some(&new), true));
        page.launcher = LauncherUpdate::Checking;
        assert!(!repair_installation_allowed(&page, Some(&new), false));
        page.launcher = LauncherUpdate::UpToDate;
        page.game_running = true;
        assert!(!repair_installation_allowed(&page, Some(&new), false));
    }

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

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
        write(
            paths.settings_json(),
            r#"{"plugins":{"anticheat":"goanticheat"}}"#,
        );
        assert!(!eos_p2p_on(&paths));
        // Easy Anti-Cheat forces it on whatever client.json says.
        write(
            paths.settings_json(),
            r#"{"plugins":{"anticheat":"easyanticheat"}}"#,
        );
        assert!(eos_p2p_on(&paths));
        // An unreadable settings.json counts as no provider.
        write(paths.settings_json(), "{not json");
        assert!(!eos_p2p_on(&paths));
    }

    /// Launcher start: the old object form is rewritten from the recorded choice, a matching
    /// list is left alone, nothing is written while the game runs, and a missing EOS plugin asks
    /// for a Repair while Easy Anti-Cheat or EOS P2P is on.
    #[test]
    fn the_launcher_start_brings_the_client_plugins_in_line() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let client = dir.path().join("client");
        std::fs::create_dir_all(paths.client_json().parent().unwrap()).unwrap();
        let old = r#"{"schema_version":1,"plugins":{"anticheat":["genonline_eos"],"transport":["genonline_eos"]}}"#;
        let read = || std::fs::read_to_string(paths.client_json()).unwrap();
        let plugins = || -> serde_json::Value {
            serde_json::from_str::<serde_json::Value>(&read()).unwrap()["plugins"].clone()
        };

        // No recorded choice: left alone, and the old form still reads as EOS P2P on.
        std::fs::write(paths.client_json(), old).unwrap();
        assert!(client_plugins_at_start(&paths, &client, || false));
        assert_eq!(read(), old);

        GameSettingsFile::update(&paths.settings_json(), |settings| {
            settings.plugins.anticheat = "easyanticheat".into();
        })
        .unwrap();
        // The game runs: nothing is written.
        assert!(client_plugins_at_start(&paths, &client, || true));
        assert_eq!(read(), old);
        // The old object form is rewritten; the plugin is missing, so a Repair is asked for.
        assert!(client_plugins_at_start(&paths, &client, || false));
        let eac =
            serde_json::json!([{"name": "genonline_eos", "anticheat": true, "transport": true}]);
        assert_eq!(plugins(), eac);
        // With the plugin installed and the list right: nothing to do, the file is unchanged.
        let plugin = client.join("plugins").join("genonline_eos");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(plugin.join("plugin.dll"), "dll").unwrap();
        std::fs::write(plugin.join("plugin.manifest"), "{}").unwrap();
        let before = read();
        assert!(!client_plugins_at_start(&paths, &client, || false));
        assert_eq!(read(), before);

        // GenOnline Anti-Cheat with EOS P2P off needs no plugin.
        GameSettingsFile::update(&paths.settings_json(), |settings| {
            settings.plugins.anticheat = "goanticheat".into();
        })
        .unwrap();
        std::fs::write(paths.client_json(), r#"{"schema_version":1,"plugins":[]}"#).unwrap();
        std::fs::remove_dir_all(&plugin).unwrap();
        assert!(!client_plugins_at_start(&paths, &client, || false));
        assert_eq!(plugins(), serde_json::json!([]));
    }

    /// Report 2: picking the Easy Anti-Cheat the home shows still saves it when a file lacks it, so
    /// Play starts the protected exe and the start-up sync keeps it.
    #[test]
    fn picking_the_shown_easy_anticheat_saves_it_where_a_file_lacks_it() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        std::fs::create_dir_all(paths.client_json().parent().unwrap()).unwrap();
        let client_eos = |paths: &AppPaths| {
            settings::client::read_client_anticheat(&paths.client_json())
                .eq_ignore_ascii_case(settings::json::ANTICHEAT_EOS)
        };
        let legacy = |paths: &AppPaths| {
            GameSettingsFile::try_load(&paths.settings_json())
                .unwrap()
                .unwrap()
                .plugins
                .anticheat
        };

        // client.json lacks it: Play would start the plain exe.
        GameSettingsFile::update(&paths.settings_json(), |settings| {
            settings.plugins.anticheat = "easyanticheat".into();
        })
        .unwrap();
        assert!(!client_eos(&paths));
        assert!(pick_anticheat(&paths, "easyanticheat", "easyanticheat", true).is_some());
        assert!(client_eos(&paths));

        // settings.json lacks it: the next start-up sync would clear it from client.json.
        GameSettingsFile::update(&paths.settings_json(), |settings| {
            settings.plugins.anticheat = "goanticheat".into();
        })
        .unwrap();
        assert!(pick_anticheat(&paths, "easyanticheat", "easyanticheat", true).is_some());
        assert_eq!(legacy(&paths), "easyanticheat");

        // Both files agree: nothing to save.
        assert!(pick_anticheat(&paths, "easyanticheat", "easyanticheat", true).is_none());
        // The legacy client keeps returning early on the shown provider.
        std::fs::write(paths.client_json(), r#"{"schema_version":1,"plugins":[]}"#).unwrap();
        assert!(pick_anticheat(&paths, "easyanticheat", "easyanticheat", false).is_none());
        assert!(!client_eos(&paths));
    }

    /// Options' provider pick reaches both clients: settings.json `plugins.anticheat` (legacy) and
    /// the `anticheat` flag of client.json's `genonline_eos` entry (renamed client), whose
    /// transport stays as it is.
    #[test]
    fn the_options_provider_is_saved_for_both_clients() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        std::fs::create_dir_all(paths.client_json().parent().unwrap()).unwrap();
        std::fs::write(
            paths.client_json(),
            r#"{"plugins":[{"name":"genonline_eos","transport":true}]}"#,
        )
        .unwrap();
        let client = |paths: &AppPaths| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(paths.client_json()).unwrap()).unwrap()
        };

        save_anticheat_provider(&paths, "goanticheat").unwrap();
        let settings = GameSettingsFile::try_load(&paths.settings_json())
            .unwrap()
            .unwrap();
        assert_eq!(settings.plugins.anticheat, "goanticheat");
        assert_eq!(
            client(&paths)["plugins"],
            serde_json::json!([{"name": "genonline_eos", "transport": true}])
        );

        save_anticheat_provider(&paths, "easyanticheat").unwrap();
        assert!(
            GameSettingsFile::try_load(&paths.settings_json())
                .unwrap()
                .unwrap()
                .is_easy_anticheat()
        );
        assert_eq!(
            client(&paths)["plugins"],
            serde_json::json!([{"name": "genonline_eos", "transport": true, "anticheat": true}])
        );

        // S7: a damaged client.json is kept as client.json.bak and a fresh one is written.
        std::fs::write(paths.client_json(), "{not json").unwrap();
        assert_eq!(
            save_anticheat_provider(&paths, "goanticheat").unwrap(),
            ClientSave::Saved
        );
        let backup = settings::client::backup_path(&paths.client_json());
        assert_eq!(std::fs::read(&backup).unwrap(), b"{not json");
        assert_eq!(client(&paths)["plugins"], serde_json::json!([]));

        // A newer game's client.json is left alone; settings.json still counts.
        let newer = r#"{"schema_version":2,"plugins":[]}"#;
        std::fs::write(paths.client_json(), newer).unwrap();
        assert_eq!(
            save_anticheat_provider(&paths, "easyanticheat").unwrap(),
            ClientSave::Newer
        );
        assert_eq!(std::fs::read_to_string(paths.client_json()).unwrap(), newer);
        assert!(
            GameSettingsFile::try_load(&paths.settings_json())
                .unwrap()
                .unwrap()
                .is_easy_anticheat()
        );
    }

    /// S7: Options' EOS P2P save backs up a damaged client.json and saves, leaves a newer one
    /// alone, and reports a save that still fails.
    #[test]
    fn the_options_eos_p2p_save_handles_an_unusable_client_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.json");
        let save =
            |on: bool| save_client_json(&path, |path| settings::client::save_eos_p2p(path, on));
        assert_eq!(save(false), ClientSave::Saved);
        assert!(!settings::client::read_eos_p2p(&path));

        std::fs::write(&path, r#"{"plugins":5}"#).unwrap();
        assert_eq!(save(false), ClientSave::Saved);
        assert!(!settings::client::read_eos_p2p(&path));
        assert_eq!(
            std::fs::read_to_string(settings::client::backup_path(&path)).unwrap(),
            r#"{"plugins":5}"#
        );

        let newer = r#"{"schema_version":2,"plugins":[{"name":"genonline_eos","transport":true}]}"#;
        std::fs::write(&path, newer).unwrap();
        assert_eq!(save(false), ClientSave::Newer);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);

        // A save that fails after the check (here: the folder is a file) is reported.
        let blocked = dir.path().join("file");
        std::fs::write(&blocked, "").unwrap();
        let inside = blocked.join("client.json");
        assert_eq!(
            save_client_json(&inside, |path| settings::client::save_eos_p2p(path, true)),
            ClientSave::Failed
        );
    }

    /// S7: the line under Options › Anti-cheat after a client.json save.
    #[test]
    fn the_anticheat_message_follows_the_client_json_save() {
        assert_eq!(
            client_save_message(ClientSave::Saved, Language::English),
            ""
        );
        assert_eq!(
            client_save_message(ClientSave::Newer, Language::English),
            "A newer game version manages these settings. Update the launcher to change them here."
        );
        assert_eq!(
            client_save_message(ClientSave::Failed, Language::English),
            "Couldn't save this setting. Check the launcher log for details."
        );
        assert_ne!(
            client_save_message(ClientSave::Failed, Language::German),
            client_save_message(ClientSave::Failed, Language::English)
        );
    }

    #[test]
    fn windows_before_10_renders_in_software_unless_the_gpu_is_forced() {
        assert_eq!(renderer_candidates(None, false), ["software"]);
        assert_eq!(
            renderer_candidates(Some("femtovg-wgpu"), false),
            ["femtovg-wgpu", "software"]
        );
        // Windows 10 and later keep trying the GPU first; software stays forceable everywhere.
        assert_eq!(
            renderer_candidates(None, true),
            ["femtovg-wgpu", "software"]
        );
        assert_eq!(renderer_candidates(Some("software"), true), ["software"]);
        assert_eq!(renderer_candidates(Some("software"), false), ["software"]);
    }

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

    #[test]
    fn data_dir_is_extracted_and_everything_else_is_forwarded() {
        let cli = parse_cli(args(&["-win", "--data-dir", "C:\\scratch", "-xres", "800"])).unwrap();
        assert_eq!(cli.data_dir, Some(PathBuf::from("C:\\scratch")));
        assert_eq!(cli.game_args, args(&["-win", "-xres", "800"]));
        assert!(parse_cli(args(&[])).unwrap().data_dir.is_none());
    }

    /// The helper modes stay first; `--uninstall` is its own mode; everything else (game
    /// arguments, `--data-dir`) starts the launcher.
    #[test]
    fn the_arguments_choose_the_mode() {
        assert_eq!(
            mode(&args(&["--serve-jobs", "--staging", r"C:\s"])),
            Mode::Helper
        );
        assert_eq!(mode(&args(&["--uninstall"])), Mode::Uninstall);
        assert_eq!(
            mode(&args(&[
                "--data-dir",
                r"C:\scratch",
                "--uninstall",
                "--silent"
            ])),
            Mode::Uninstall
        );
        assert_eq!(
            mode(&args(&["--replace-launcher", "--parent-pid", "42"])),
            Mode::ReplaceLauncher
        );
        // Only as the first argument, so a game argument can never replace the launcher.
        assert_eq!(mode(&args(&["-win", "--replace-launcher"])), Mode::Launcher);
        assert_eq!(mode(&args(&[])), Mode::Launcher);
        assert_eq!(
            mode(&args(&[
                "-win",
                "--data-dir",
                r"C:\scratch",
                "-xres",
                "800"
            ])),
            Mode::Launcher
        );
    }

    #[test]
    fn data_dir_must_be_absolute_and_present() {
        assert!(parse_cli(args(&["--data-dir", "relative"])).is_err());
        assert!(parse_cli(args(&["--data-dir"])).is_err());
    }
}
