//! Options > Troubleshooting and Content & plugins: the state behind the `Diagnostics` and
//! `ContentInfo` Slint globals and the background work they start. Everything slow (network,
//! hashing, file copies) runs on the tokio runtime or a blocking worker, and results come back to
//! the UI thread through `slint::spawn_local`.

use super::{
    anticheat::spawn_eac_install,
    compat,
    home::apply_page,
    setup::spawn_client_install,
    shared::{Shared, State, game_paths, set_text},
    update::dispatch,
};
use crate::{About, App, ContentInfo, DiagItem, Diagnostics, GameFiles, GameFilesItem};
use genonline_launcher::{
    Language,
    anticheat::eac::EacStatus,
    delivery::packs,
    diagnostics::{
        self, Context, DiagnosticsResult, bundle, net::Endpoints, report, system_logs, view,
    },
    game::{
        compat_flags, layout,
        patch::PatchDetector,
        patch_pack,
        version::{self, PatchStatus},
    },
    launcher::{
        app_state,
        game_files::{self, Busy},
        main_page::Event,
        repair_plan::{self, RepairScope},
    },
    platform::{
        log, shell,
        system::SystemMachine,
        vcruntime::{self, RuntimeAction},
    },
    settings::json::Channel,
    text,
    text::{
        licenses,
        options_text::{self, Latest},
    },
    tr,
    updater::Cancel,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Notice {
    Cancelled,
    Failed,
}

/// What a confirmation asks for: the whole Repair, or the Easy Anti-Cheat row's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RepairAsk {
    All,
    Anticheat,
}

/// One Repair under way: the games still to repair and why the repair stopped.
struct RepairRun {
    pending: VecDeque<(app_state::Game, Channel)>,
    current: Option<(app_state::Game, Channel)>,
    failure: Option<String>,
    /// Easy Anti-Cheat is set up once the client files are whole.
    eac: bool,
}

struct DiagRun {
    running: bool,
    result: Option<DiagnosticsResult>,
    notice: Option<Notice>,
    abort: Option<tokio::task::AbortHandle>,
}

/// All state of the two tabs. `Shared` owns one.
pub struct OptionsState {
    patch: Arc<PatchDetector>,
    /// The patch status the home facts show (offline check first, then the GitHub lookup).
    pub patch_status: Option<PatchStatus>,
    /// The active profile loads the patch: a patch it leaves out never recommends a repair.
    pub patch_enabled: bool,
    patch_page: Option<String>,
    patch_latest: Latest,
    diag: DiagRun,
    repair_busy: bool,
    repair_message: Option<(String, bool)>,
    repair_run: Option<RepairRun>,
    /// A confirmation that is being prepared or waits for the player.
    repair_ask: Option<RepairAsk>,
    /// Troubleshooting > Game files, Zero Hour first and then Generals.
    game_files: [game_files::Entry; 2],
    /// Generate support bundle: the checks run first, and the zip is written when they end.
    bundle_busy: bool,
    bundle_message: Option<(String, bool)>,
    names: Vec<String>,
    launcher_dir: PathBuf,
    /// The game-running flag the actions were last drawn for.
    game_running: bool,
}

impl OptionsState {
    pub fn new(patch: Arc<PatchDetector>) -> Self {
        let launcher_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .unwrap_or_default();
        Self {
            patch,
            patch_status: None,
            patch_enabled: true,
            patch_page: None,
            patch_latest: Latest::Checking,
            diag: DiagRun {
                running: false,
                result: None,
                notice: None,
                abort: None,
            },
            repair_busy: false,
            repair_message: None,
            repair_run: None,
            repair_ask: None,
            game_files: Default::default(),
            bundle_busy: false,
            bundle_message: None,
            names: report::candidate_names(),
            launcher_dir,
            game_running: false,
        }
    }

    /// The patch service (the watcher invalidates its cache and reads the patch file path).
    pub fn patch_detector(&self) -> Arc<PatchDetector> {
        self.patch.clone()
    }

    /// The patch is Missing or Unrecognized and turned on (`RequiresRepair`).
    pub fn patch_repair_recommended(&self) -> bool {
        self.patch_status.as_ref().is_some_and(|status| {
            version::community_patch_repair_recommended(status, self.patch_enabled)
        })
    }
}

fn game_folder(shared: &Shared) -> PathBuf {
    shared.launcher.as_ref().map_or_else(
        || PathBuf::from(&shared.session.game_directory),
        |launcher| launcher.game_dir.clone(),
    )
}

fn items(rows: Vec<view::Row>) -> ModelRc<DiagItem> {
    ModelRc::new(VecModel::from(
        rows.into_iter()
            .map(|row| DiagItem {
                header: set_text(row.header),
                title: set_text(row.title),
                detail: set_text(row.detail),
                status: set_text(row.status),
                tone: row.tone.into(),
            })
            .collect::<Vec<_>>(),
    ))
}

pub fn apply_diagnostics(ui: &App, shared: &Shared) {
    let (o, language) = (&shared.options, shared.session.language);
    let d = ui.global::<Diagnostics>();
    let (rows, state) = if o.diag.running {
        (view::rows(None, &o.names, language), 1)
    } else if let Some(result) = &o.diag.result {
        (view::rows(Some(result), &o.names, language), 2)
    } else {
        (Vec::new(), 0)
    };
    d.set_items(items(rows));
    d.set_state(state);
    let (summary, warn) = if o.diag.running {
        (
            options_text::diagnostics_running(language).to_owned(),
            false,
        )
    } else if let Some(result) = &o.diag.result {
        (view::summary(result, language), result.issue_count() > 0)
    } else {
        match o.diag.notice {
            Some(Notice::Cancelled) => (
                options_text::diagnostics_cancelled(language).to_owned(),
                false,
            ),
            Some(Notice::Failed) => (options_text::diagnostics_failed(language).to_owned(), true),
            None => (options_text::diagnostics_ready(language).to_owned(), false),
        }
    };
    d.set_summary(set_text(summary));
    d.set_summary_warn(warn);
    apply_repair(ui, shared);
}

fn apply_repair(ui: &App, shared: &Shared) {
    let o = &shared.options;
    let d = ui.global::<Diagnostics>();
    d.set_repair_busy(o.repair_busy);
    d.set_repair_enabled(!repair_blocked(shared));
    let (message, is_error) = o.repair_message.clone().unwrap_or_default();
    d.set_repair_message(set_text(message));
    d.set_repair_message_error(is_error);
    d.set_bundle_busy(o.bundle_busy);
    let (message, is_error) = o.bundle_message.clone().unwrap_or_default();
    d.set_bundle_message(set_text(message));
    d.set_bundle_message_error(is_error);
    apply_game_files(ui, shared);
}

fn slot(game: app_state::Game) -> usize {
    match game {
        app_state::Game::ZeroHour => 0,
        app_state::Game::Generals => 1,
    }
}

/// The games that are set up, in the order of the rows.
fn game_files_folders(shared: &Shared) -> Vec<(app_state::Game, PathBuf)> {
    let Some(launcher) = shared.launcher.as_ref() else {
        return Vec::new();
    };
    [
        (app_state::Game::ZeroHour, &launcher.game_dir),
        (app_state::Game::Generals, &launcher.generals_dir),
    ]
    .into_iter()
    .filter(|(_, folder)| !folder.as_os_str().is_empty())
    .map(|(game, folder)| (game, folder.clone()))
    .collect()
}

fn apply_game_files(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let rows: Vec<GameFilesItem> = game_files_folders(shared)
        .into_iter()
        .map(|(game, _)| {
            let view = game_files::view(&shared.options.game_files[slot(game)], language);
            GameFilesItem {
                // A product name, not translated.
                game: match game {
                    app_state::Game::ZeroHour => "Zero Hour",
                    app_state::Game::Generals => "Generals",
                }
                .into(),
                status: set_text(view.status),
                detail: set_text(view.detail),
                tone: view.tone.into(),
                can_fix: view.can_fix,
                can_undo: view.can_undo,
                busy: view.busy,
                message: set_text(view.message),
                message_error: view.message_error,
            }
        })
        .collect();
    let g = ui.global::<GameFiles>();
    g.set_items(ModelRc::new(VecModel::from(rows)));
    g.set_enabled(!repair_blocked(shared));
}

/// Check, fix or undo of the game at row `index`, on a blocking worker. A fix or an undo checks again, so the row shows the result.
fn run_game_files(ui: &App, state: &State, index: i32, busy: Busy) {
    let (game, folder, paths, runtime) = {
        let mut s = state.borrow_mut();
        let Some((game, folder)) = usize::try_from(index)
            .ok()
            .and_then(|index| game_files_folders(&s).into_iter().nth(index))
        else {
            return;
        };
        if repair_blocked(&s) || s.options.game_files[slot(game)].busy.is_some() {
            return;
        }
        let entry = &mut s.options.game_files[slot(game)];
        entry.busy = Some(busy);
        entry.message = None;
        apply_game_files(ui, &s);
        (game, folder, s.paths.clone(), s.runtime.clone())
    };
    let handle = runtime.spawn_blocking(move || {
        let result = match busy {
            Busy::Checking => None,
            // Repair asks for this on every run, so it moves files only when a check finds stray
            // ones: fixing may ask for administrator permission.
            Busy::Fixing => matches!(
                game_files::check_with(&paths, game, &folder).finding,
                game_files::Finding::Fixable(_)
            )
            .then(|| game_files::fix(&paths, game, &folder)),
            Busy::Undoing => Some(game_files::undo(&paths, game, &folder)),
        };
        (result, game_files::check_with(&paths, game, &folder))
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        let language = s.session.language;
        let entry = &mut s.options.game_files[slot(game)];
        entry.busy = None;
        match outcome {
            Ok((result, checked)) => {
                entry.finding = Some(checked.finding);
                entry.can_undo = checked.can_undo;
                entry.message =
                    result.map(|result| game_files::outcome_message(busy, &result, language));
            }
            Err(error) => {
                log::warning("Diagnostics", &format!("Game files check failed: {error}"));
                entry.message = Some((
                    tr!(language, "The game files could not be checked.").to_owned(),
                    true,
                ));
            }
        }
        apply_game_files(&ui, &s);
    });
}

pub fn apply_content(ui: &App, shared: &Shared) {
    let (o, language) = (&shared.options, shared.session.language);
    let c = ui.global::<ContentInfo>();
    c.set_patch_latest(set_text(options_text::latest_text(
        &o.patch_latest,
        language,
    )));
    c.set_patch_link(o.patch_page.is_some());
    let (installed, installed_tone) =
        options_text::patch_installed(o.patch_status.as_ref(), language);
    c.set_patch_installed(set_text(installed));
    c.set_patch_installed_tone(installed_tone.into());
    let recommended = o.patch_repair_recommended();
    c.set_patch_repair_notice(set_text(
        options_text::patch_repair_notice(o.patch_status.as_ref(), recommended, language)
            .unwrap_or_default(),
    ));
    c.set_launcher_dir(set_text(o.launcher_dir.to_string_lossy().into_owned()));
    c.set_generals_dir(set_text(
        shared
            .launcher
            .as_ref()
            .map(|launcher| launcher.generals_dir.to_string_lossy().into_owned())
            .unwrap_or_default(),
    ));
    c.set_zero_hour_generals_dir(set_text(
        zero_hour_generals(shared)
            .map(|folder| folder.to_string_lossy().into_owned())
            .unwrap_or_default(),
    ));
    c.set_generals_note(set_text(shared.generals_note.clone().unwrap_or_default()));
    let documents = |game| shared.paths.for_game(game).documents_data().to_path_buf();
    let shown = |path: PathBuf| set_text(path.to_string_lossy().into_owned());
    c.set_zerohour_documents_dir(shown(documents(app_state::Game::ZeroHour)));
    c.set_generals_documents_dir(shown(documents(app_state::Game::Generals)));
}

/// Called after every page event: when the game started or stopped, the Control Bar Pro and
/// repair actions follow.
pub fn sync_game_state(ui: &App, shared: &mut Shared) {
    if shared.options.game_running == shared.page.game_running {
        return;
    }
    shared.options.game_running = shared.page.game_running;
    apply_content(ui, shared);
    apply_repair(ui, shared);
    crate::gui::prefs_ui::sync_game_state(ui, shared);
}

fn apply_patch(ui: &App, shared: &mut Shared, status: &PatchStatus, enabled: bool) {
    let checked = shared
        .launcher
        .as_ref()
        .is_some_and(|launcher| launcher.documents_patch_checked(enabled));
    if let Some(home) = &mut shared.home {
        home.patch = status.clone();
        home.patch_enabled = checked;
    }
    apply_page(ui, shared);
}

/// The home refresh found the patch by local hash only. An unknown hash is resolved against the
/// GitHub releases (and retried on the next refresh while that fails). The home reads the
/// Documents copy, which only the old client loads, so with a new client the data pack it loads
/// is checked instead.
pub fn home_loaded(ui: &App, state: &State, status: PatchStatus, enabled: bool) {
    let new_client = {
        let s = state.borrow();
        s.launcher
            .as_ref()
            .is_some_and(|launcher| launcher.patch_pack_folder(&s.paths).is_some())
    };
    if new_client {
        spawn_patch_detection(ui, state, false);
        return;
    }
    let unresolved = status == PatchStatus::VerificationUnavailable;
    {
        let mut s = state.borrow_mut();
        s.options.patch_page = s.options.patch.release_page(&status);
        s.options.patch_status = Some(status);
        s.options.patch_enabled = enabled;
        apply_content(ui, &s);
    }
    if unresolved {
        spawn_patch_detection(ui, state, false);
    }
}

fn install_patch_pack_local(state: &State) {
    let s = state.borrow();
    if let Some(request) = s
        .launcher
        .as_ref()
        .and_then(|launcher| launcher.community_patch_request(&s.paths, &s.updater))
    {
        patch_pack::install_local(&request);
    }
}

/// Installs the community patch release of the pack feed as a data pack of the new client off the
/// UI thread. Runs at start and when the detection finds the patch enabled. A failure is a warning
/// and the next start retries.
pub fn spawn_patch_pack_install(state: &State) {
    let (request, channel, delivery, cache, runtime) = {
        let s = state.borrow();
        let Some(launcher) = &s.launcher else { return };
        let Some(request) = launcher.patch_request(&s.paths, &s.updater) else {
            return;
        };
        (
            request,
            launcher.delivery_channel(),
            s.updater.delivery.clone(),
            s.paths.community_patch_cache(),
            s.runtime.clone(),
        )
    };
    runtime.spawn_blocking(move || {
        // A verified Documents copy is in place before the feed answers.
        patch_pack::install_local(&request);
        let installed = packs::configured(&delivery)
            .map_err(|error| error.to_string())
            .and_then(|(bucket, keys)| {
                patch_pack::install_from_feed(
                    &bucket,
                    &keys,
                    channel,
                    &request,
                    &cache,
                    &Cancel::new(),
                )
            });
        if let Err(why) = installed {
            log::warning(
                "Community patch",
                &format!("Could not install the patch from the pack feed: {why}"),
            );
        }
    });
}

/// The community patch release the pack feed of `game` on `channel` offers.
fn feed_patch_release(
    delivery: &genonline_launcher::settings::config::Delivery,
    game: genonline_launcher::game::detect::Game,
    channel: genonline_launcher::settings::json::Channel,
) -> Option<String> {
    let index = packs::configured(delivery)
        .and_then(|(bucket, keys)| packs::read_index(&bucket, &keys, game, channel))
        .inspect_err(|error| {
            log::warning(
                "Community patch",
                &format!("Could not look up the latest release: {error}"),
            );
        })
        .ok()?;
    Some(
        index
            .get(genonline_launcher::game::datapacks::COMMUNITY_PATCH)?
            .release
            .clone(),
    )
}

/// The patch file changed on disk (the watcher settled): runs the detection again off the UI
/// thread and updates the home fact and the Content tab.
pub fn patch_file_changed(ui: &App, state: &State) {
    log::info(
        "Community patch",
        "The patch file changed; checking it again",
    );
    install_patch_pack_local(state);
    spawn_patch_detection(ui, state, false);
}

/// `with_latest` also looks up the newest release.
fn spawn_patch_detection(ui: &App, state: &State, with_latest: bool) {
    let (detector, runtime, enabled, pack_folder, recorded) = {
        let mut s = state.borrow_mut();
        if with_latest {
            s.options.patch_latest = Latest::Checking;
            apply_content(ui, &s);
        }
        (
            s.options.patch.clone(),
            s.runtime.clone(),
            s.launcher
                .as_ref()
                .is_some_and(|launcher| launcher.community_patch_wanted()),
            s.launcher
                .as_ref()
                .and_then(|launcher| launcher.patch_pack_folder(&s.paths)),
            s.launcher
                .as_ref()
                .and_then(|launcher| launcher.community_patch_recorded(&s.paths)),
        )
    };
    let detect = {
        let detector = detector.clone();
        runtime.spawn(async move {
            let result = detector.detect(pack_folder.as_deref(), recorded).await;
            (result, enabled)
        })
    };
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok((result, enabled)) = detect.await else {
            return;
        };
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.options.patch_page = s.options.patch.release_page(&result.status);
        s.options.patch_status = Some(result.status.clone());
        s.options.patch_enabled = enabled;
        apply_patch(&ui, &mut s, &result.status, enabled);
        apply_content(&ui, &s);
        drop(s);
        spawn_patch_pack_install(&shared);
    });
    if with_latest {
        let (delivery, target) = {
            let s = state.borrow();
            (
                s.updater.delivery.clone(),
                s.launcher
                    .as_ref()
                    .map(|launcher| (launcher.game, launcher.delivery_channel())),
            )
        };
        let latest = runtime.spawn_blocking(move || {
            let (game, channel) = target?;
            feed_patch_release(&delivery, game, channel)
        });
        let (weak, shared) = (ui.as_weak(), state.clone());
        let _ = slint::spawn_local(async move {
            let latest = latest.await.ok().flatten();
            let Some(ui) = weak.upgrade() else { return };
            let mut s = shared.borrow_mut();
            s.options.patch_latest = latest.map_or(Latest::Unavailable, Latest::Known);
            apply_content(&ui, &s);
        });
    }
}

/// The Options view was opened: look up the patch.
pub fn opened(ui: &App, state: &State) {
    spawn_patch_detection(ui, state, true);
    apply_diagnostics(ui, &state.borrow());
    // Troubleshooting shows each game folder's state; Repair is the only button that fixes it.
    let count = game_files_folders(&state.borrow()).len();
    for index in 0..count {
        run_game_files(ui, state, i32::try_from(index).unwrap_or(0), Busy::Checking);
    }
}

/// The checks look at the client Play runs for the game of the rail and at that game's Documents
/// folder.
fn diagnostics_context(shared: &Shared) -> Context {
    let paths = &shared.paths;
    let (client_exe, client_release, client_json, game_exes) = match &shared.launcher {
        Some(launcher) => (
            launcher.play_client_exe(paths),
            launcher.play_client_release(paths),
            paths.client_json(),
            compat_flags::user_exes(paths, launcher.game, launcher.retail_dir()),
        ),
        None => (
            game_folder(shared).join(genonline_launcher::game::detect::Game::ZeroHour.client_exe()),
            None,
            paths.client_json(),
            Vec::new(),
        ),
    };
    Context {
        game_dir: client_exe
            .parent()
            .map_or_else(|| game_folder(shared), Path::to_path_buf),
        client_exe,
        game_exes,
        client_release,
        documents_data: game_paths(shared).documents_data().to_path_buf(),
        launcher_dir: shared.options.launcher_dir.clone(),
        updater: shared.updater.clone(),
        client_json,
        launcher_json: shared.paths.launcher_json(),
        patch: shared.options.patch.clone(),
        patch_folder: shared
            .launcher
            .as_ref()
            .and_then(|launcher| launcher.patch_pack_folder(paths)),
        patch_release: shared
            .launcher
            .as_ref()
            .and_then(|launcher| launcher.community_patch_recorded(paths)),
        patch_wanted: shared
            .launcher
            .as_ref()
            .is_some_and(|launcher| launcher.community_patch_wanted()),
        stats: shared.channel_stats(),
        system: Arc::new(SystemMachine),
        endpoints: Endpoints::default(),
    }
}

fn run_diagnostics(ui: &App, state: &State) {
    let (context, runtime) = {
        let mut s = state.borrow_mut();
        if s.options.diag.running {
            return;
        }
        s.options.diag.running = true;
        s.options.diag.result = None;
        s.options.diag.notice = None;
        apply_diagnostics(ui, &s);
        (diagnostics_context(&s), s.runtime.clone())
    };
    let handle = runtime.spawn(diagnostics::run(Arc::new(context)));
    state.borrow_mut().options.diag.abort = Some(handle.abort_handle());
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.options.diag.running = false;
        s.options.diag.abort = None;
        let bundle = std::mem::take(&mut s.options.bundle_busy);
        match outcome {
            Ok(result) => s.options.diag.result = Some(result),
            Err(error) if error.is_cancelled() => {
                log::info("Diagnostics", "Checks cancelled");
                s.options.diag.notice = Some(Notice::Cancelled);
            }
            Err(error) => {
                log::warning("Diagnostics", &format!("Checks failed: {error}"));
                s.options.diag.notice = Some(Notice::Failed);
            }
        }
        apply_diagnostics(&ui, &s);
        drop(s);
        if bundle {
            write_bundle(&ui, &shared);
        }
    });
}

/// Generate support bundle: runs the checks again, so the report is current, then writes the zip.
fn support_bundle(ui: &App, state: &State) {
    {
        let mut s = state.borrow_mut();
        if s.options.diag.running || s.options.bundle_busy {
            return;
        }
        s.options.bundle_busy = true;
        s.options.bundle_message = None;
    }
    run_diagnostics(ui, state);
}

fn write_bundle(ui: &App, state: &State) {
    let (report_text, dir, logs_dir, dumps_dir, names, runtime, language) = {
        let mut s = state.borrow_mut();
        let language = s.session.language;
        let Some(result) = s.options.diag.result.as_ref() else {
            s.options.bundle_message = Some((
                tr!(
                    language,
                    "The checks did not finish, so no support bundle was made."
                )
                .to_owned(),
                true,
            ));
            apply_repair(ui, &s);
            return;
        };
        let report_text =
            report::build_report(result, &log::global().recent_for_report(), &s.options.names);
        s.options.bundle_busy = true;
        apply_repair(ui, &s);
        (
            report_text,
            s.paths.local_root().join("support"),
            s.paths.logs_dir(),
            s.paths.local_root().join("crashes").join("CrashDumps"),
            s.options.names.clone(),
            s.runtime.clone(),
            language,
        )
    };
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let handle = runtime.spawn_blocking(move || {
        let system = system_logs::collect();
        bundle::write(
            &dir,
            &stamp,
            &report_text,
            &logs_dir,
            &dumps_dir,
            system,
            &names,
        )
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.options.bundle_busy = false;
        s.options.bundle_message = Some(match outcome {
            Ok(Ok(path)) => {
                log::info("Diagnostics", "Support bundle written");
                if let Some(folder) = path.parent()
                    && let Err(error) = shell::open_folder(folder)
                {
                    log::warning(
                        "Diagnostics",
                        &format!("Could not open the folder: {error}"),
                    );
                }
                let path = path.display().to_string();
                (
                    tr!(
                        language,
                        "Support bundle saved as {path}. Send this file to support.",
                        path
                    ),
                    false,
                )
            }
            Ok(Err(error)) => {
                log::warning("Diagnostics", &format!("Support bundle failed: {error}"));
                let detail = error.to_string();
                (
                    tr!(
                        language,
                        "The support bundle could not be saved: {detail}",
                        detail
                    ),
                    true,
                )
            }
            Err(error) => {
                let detail = error.to_string();
                (
                    tr!(
                        language,
                        "The support bundle could not be saved: {detail}",
                        detail
                    ),
                    true,
                )
            }
        });
        apply_repair(&ui, &s);
    });
}

fn cancel_diagnostics(state: &State) {
    if let Some(abort) = state.borrow().options.diag.abort.as_ref() {
        abort.abort();
    }
}

/// The folder that holds the Generals Online client of the selected game.
fn open_install_folder(state: &State) {
    let dir = {
        let s = state.borrow();
        s.paths.client_root(s.session.game).to_path_buf()
    };
    if let Err(error) = std::fs::create_dir_all(&dir).and_then(|()| shell::open_folder(&dir)) {
        log::warning(
            "Diagnostics",
            &format!("Could not open the install folder: {error}"),
        );
    }
}

/// Repair cannot start while the game runs, an update or a client install is under way, or a
/// repair already runs.
fn repair_blocked(shared: &Shared) -> bool {
    shared.launcher.is_none()
        || shared.page.game_running
        || !shared.page.options_enabled()
        || shared.page.launcher_blocks()
        || shared.client_move.is_some()
        || shared
            .game_install
            .as_ref()
            .is_some_and(|install| install.running)
        || shared.options.repair_busy
}

/// The one Repair of the home and of Options > Troubleshooting, for the game and channel of the
/// rail, once the player confirmed it in [`ask_repair`]: cleans the compatibility settings,
/// installs the Visual C++ runtime when it is missing, verifies the client files and the community
/// patch the profile loads, downloads only what is missing or damaged, and then sets up the
/// anti-cheat when it is missing or chosen. The legacy client is left as it is.
pub(super) fn repair_all(ui: &App, state: &State) {
    // Mods, data packs and the patch choice are the player's, so Repair restores only the
    // launcher's own files and leaves extra files in the game folder where they are.
    let runtime_install = {
        let mut s = state.borrow_mut();
        let language = s.session.language;
        if repair_blocked(&s) {
            s.options.repair_message =
                Some((text::repair_unavailable_text(language).to_owned(), true));
            apply_repair(ui, &s);
            return;
        }
        let Some(launcher) = s.launcher.as_ref() else {
            return;
        };
        let pending = launcher.repair_target().into_iter().collect();
        let runtime_install = repair_installs_runtime(&s);
        let eac = repair_sets_up_eac(&s);
        s.options.repair_busy = true;
        s.options.repair_message = None;
        s.options.repair_run = Some(RepairRun {
            pending,
            current: None,
            failure: None,
            eac,
        });
        apply_repair(ui, &s);
        runtime_install
    };
    log::info("Repair", "Repair started");
    compat::offer_all_users_repair(ui, state, false);
    if runtime_install {
        dispatch(
            ui,
            state,
            Event::RuntimeInstallRequested(RuntimeAction::Install),
        );
    }
    start_next_client(ui, state);
}

/// The Visual C++ runtime is missing, so the repair installs it.
fn repair_installs_runtime(shared: &Shared) -> bool {
    let package = shared
        .updater
        .game_runtime
        .for_this_system()
        .package_version();
    shared
        .runtime_status
        .as_ref()
        .and_then(|status| vcruntime::offered_action(status, package))
        == Some(RuntimeAction::Install)
}

/// A check that could not answer is repaired too: the setup's own verify settles it. An installed
/// one is repaired when it is the chosen anti-cheat, since a verify passes for a service that
/// still fails the game.
fn repair_sets_up_eac(shared: &Shared) -> bool {
    match shared.eac_status {
        Some(
            EacStatus::NotInstalled
            | EacStatus::NotInstalledNoSetup
            | EacStatus::CheckFailed
            | EacStatus::CheckTimedOut,
        ) => true,
        Some(EacStatus::Installed) => genonline_launcher::settings::json::is_easy_anticheat_value(
            &genonline_launcher::settings::client::read_client_anticheat(
                &shared.paths.client_json(),
            ),
        ),
        _ => false,
    }
}

/// Every Repair asks first: the player sees which folders change, how many files are replaced or
/// removed and what runs with administrator rights, and nothing changes before Continue. The
/// counts are read off the UI thread.
pub(super) fn ask_repair(ui: &App, state: &State, ask: RepairAsk) {
    let (scope, paths, runtime) = {
        let mut s = state.borrow_mut();
        let language = s.session.language;
        if s.options.repair_ask.is_some() {
            return;
        }
        let Some(launcher) = s.launcher.as_ref() else {
            return;
        };
        // The row reports why it cannot run itself, and that changes nothing.
        let eac_blocked = ask == RepairAsk::Anticheat
            && (s.page.game_running
                || launcher.new_client_folder(&s.paths).is_none()
                || !text::eac_action(s.eac_status.as_ref(), s.eac_busy, language).1);
        if eac_blocked {
            drop(s);
            spawn_eac_install(ui, state);
            return;
        }
        if ask == RepairAsk::All && repair_blocked(&s) {
            s.options.repair_message =
                Some((text::repair_unavailable_text(language).to_owned(), true));
            apply_repair(ui, &s);
            return;
        }
        let game = launcher.game;
        let installed = launcher
            .new_client_folder(&s.paths)
            .and_then(|view| view.parent().map(Path::to_path_buf));
        let client = match ask {
            RepairAsk::All => launcher.repair_target().map(|(game, channel)| {
                let root = installed.clone().unwrap_or_else(|| {
                    layout::game_folder(
                        &s.paths,
                        game,
                        layout::Location::AppData,
                        launcher.retail_dir(),
                    )
                });
                (root, channel)
            }),
            RepairAsk::Anticheat => installed.map(|root| (root, launcher.delivery_channel())),
        };
        let scope = RepairScope {
            game,
            game_files: (ask == RepairAsk::All)
                .then(|| {
                    game_files_folders(&s)
                        .into_iter()
                        .find(|(folder_game, _)| *folder_game == game)
                        .map(|(_, folder)| folder)
                })
                .flatten(),
            reinstall: ask == RepairAsk::All && client.is_some(),
            client,
            eac_setup: ask == RepairAsk::Anticheat || repair_sets_up_eac(&s),
            runtime_install: ask == RepairAsk::All && repair_installs_runtime(&s),
        };
        s.options.repair_ask = Some(ask);
        (scope, s.paths.clone(), s.runtime.clone())
    };
    let handle = runtime.spawn_blocking(move || repair_plan::gather(&paths, &scope));
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let plan = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        let language = state.borrow().session.language;
        match plan {
            Ok(plan) => {
                ui.set_repair_detail(text::repair_confirm_text(&plan, language).into());
                ui.set_repair_prompt(true);
            }
            Err(error) => {
                log::warning("Repair", &format!("Could not list the changes: {error}"));
                state.borrow_mut().options.repair_ask = None;
            }
        }
    });
}

/// Continue in the confirmation: the asked Repair starts.
pub(super) fn confirm_repair(ui: &App, state: &State) {
    let ask = state.borrow_mut().options.repair_ask.take();
    log::info("Repair", &format!("The player confirmed {ask:?}"));
    match ask {
        Some(RepairAsk::All) => repair_all(ui, state),
        Some(RepairAsk::Anticheat) => spawn_eac_install(ui, state),
        None => {}
    }
}

/// Cancel in the confirmation: nothing changes.
pub(super) fn cancel_repair(state: &State) {
    if let Some(ask) = state.borrow_mut().options.repair_ask.take() {
        log::info("Repair", &format!("The player cancelled {ask:?}"));
    }
}

/// Starts the install of the next client of the repair, or finishes the repair when none is left.
fn start_next_client(ui: &App, state: &State) {
    let next = {
        let mut s = state.borrow_mut();
        let Some(run) = s.options.repair_run.as_mut() else {
            return;
        };
        run.current = run.pending.pop_front();
        run.current
    };
    let Some((game, channel)) = next else {
        finish_repair(ui, state);
        return;
    };
    spawn_client_install(ui, state, game, channel);
    // An install that cannot start reports its reason in place and never finishes later.
    let refused = {
        let s = state.borrow();
        match s.game_install.as_ref() {
            Some(install) if install.running => None,
            install => Some(
                install
                    .and_then(|install| install.failure.clone())
                    .unwrap_or_else(|| {
                        text::repair_unavailable_text(s.session.language).to_owned()
                    }),
            ),
        }
    };
    if let Some(failure) = refused {
        continue_repair(ui, state, Some(failure), false);
    }
}

/// The end of each client install: a repair goes on with the next client, and stops at a failed
/// or cancelled one.
pub(super) fn continue_repair(ui: &App, state: &State, failure: Option<String>, cancelled: bool) {
    {
        let mut s = state.borrow_mut();
        let language = s.session.language;
        let Some(run) = s.options.repair_run.as_mut() else {
            return;
        };
        if cancelled || failure.is_some() {
            run.pending.clear();
            run.failure = Some(
                failure.unwrap_or_else(|| tr!(language, "The install was cancelled.").to_owned()),
            );
        }
    }
    start_next_client(ui, state);
}

/// Shows one line for the whole repair once the clients are done.
fn finish_repair(ui: &App, state: &State) {
    let mut s = state.borrow_mut();
    let language = s.session.language;
    let ready = s.options.repair_run.as_ref().is_some_and(|run| {
        run.pending.is_empty() && (run.current.is_none() || run.failure.is_some())
    });
    let installing = s
        .game_install
        .as_ref()
        .is_some_and(|install| install.running);
    if !ready || installing {
        return;
    }
    let Some(run) = s.options.repair_run.take() else {
        return;
    };
    let failed = run
        .current
        .zip(run.failure.as_deref())
        .map(|((game, channel), failure)| (client_name(game, channel, language), failure));
    let clients = options_text::repair_clients_text(
        failed
            .as_ref()
            .map(|(name, failure)| (name.as_str(), *failure)),
        language,
    );
    log::info("Repair", &format!("Repair finished: {clients}"));
    s.options.repair_message = Some((clients, failed.is_some()));
    s.options.repair_busy = false;
    apply_repair(ui, &s);
    drop(s);
    // After the clients, so the setup reads the product from whole EasyAntiCheat files.
    if run.eac {
        spawn_eac_install(ui, state);
    }
}

fn client_name(game: app_state::Game, channel: Channel, language: Language) -> String {
    let channel = match channel {
        Channel::Live => tr!(language, "Live"),
        Channel::Test => tr!(language, "Test"),
    };
    format!("{} {channel}", game.name())
}

/// The Generals data Zero Hour loads: its own ZH_Generals first, else the Generals folder.
fn zero_hour_generals(shared: &Shared) -> Option<std::path::PathBuf> {
    let launcher = shared.launcher.as_ref()?;
    genonline_launcher::game::detect::zero_hour_generals_data(
        &launcher.game_dir,
        &launcher.generals_dir,
    )
}

fn open_known_folder(state: &State, kind: &str) {
    let path = {
        let s = state.borrow();
        match kind {
            "game" => game_folder(&s),
            "generals" => match &s.launcher {
                Some(launcher) if !launcher.generals_dir.as_os_str().is_empty() => {
                    launcher.generals_dir.clone()
                }
                _ => return,
            },
            "zero-hour-generals" => match zero_hour_generals(&s) {
                Some(folder) => folder,
                None => return,
            },
            "launcher" => s.options.launcher_dir.clone(),
            "client-zerohour" => s.paths.client_root(app_state::Game::ZeroHour).to_path_buf(),
            "client-generals" => s.paths.client_root(app_state::Game::Generals).to_path_buf(),
            "documents-zerohour" => s
                .paths
                .for_game(app_state::Game::ZeroHour)
                .documents_data()
                .to_path_buf(),
            "documents-generals" => s
                .paths
                .for_game(app_state::Game::Generals)
                .documents_data()
                .to_path_buf(),
            _ => return,
        }
    };
    if let Err(error) = shell::open_folder(&path) {
        log::warning(
            "Options",
            &format!("Could not open the {kind} folder: {error}"),
        );
    }
}

fn open_patch_page(state: &State) {
    let page = state.borrow().options.patch_page.clone();
    if let Some(page) = page
        && let Err(error) = shell::open_url(&page)
    {
        log::warning(
            "Options",
            &format!("Could not open the release page: {error}"),
        );
    }
}

/// Wires the `Components` global: the optional components and their install state.
pub fn wire_components(_ui: &App, _state: &State) {}

pub fn wire(ui: &App, state: &State) {
    let d = ui.global::<Diagnostics>();
    let (weak, shared) = (ui.as_weak(), state.clone());
    d.on_run(move || {
        if let Some(ui) = weak.upgrade() {
            run_diagnostics(&ui, &shared);
        }
    });
    let shared = state.clone();
    d.on_cancel(move || cancel_diagnostics(&shared));
    let shared = state.clone();
    d.on_open_install_folder(move || open_install_folder(&shared));
    let (weak, shared) = (ui.as_weak(), state.clone());
    d.on_support_bundle(move || {
        if let Some(ui) = weak.upgrade() {
            support_bundle(&ui, &shared);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    d.on_repair(move || {
        if let Some(ui) = weak.upgrade() {
            ask_repair(&ui, &shared, RepairAsk::All);
        }
    });

    let g = ui.global::<GameFiles>();
    let start = |busy| {
        let (weak, shared) = (ui.as_weak(), state.clone());
        move |index| {
            if let Some(ui) = weak.upgrade() {
                run_game_files(&ui, &shared, index, busy);
            }
        }
    };
    g.on_check(start(Busy::Checking));
    g.on_fix(start(Busy::Fixing));
    g.on_undo(start(Busy::Undoing));

    let c = ui.global::<ContentInfo>();
    let shared = state.clone();
    c.on_open_patch_page(move || open_patch_page(&shared));
    let shared = state.clone();
    c.on_open_folder(move |kind| open_known_folder(&shared, kind.as_str()));

    wire_about(ui);
}

fn wire_about(ui: &App) {
    let about = ui.global::<About>();
    about.set_version(env!("CARGO_PKG_VERSION").into());
    about.set_packages(i32::try_from(licenses::rust_package_count()).unwrap_or(i32::MAX));
    let weak = ui.as_weak();
    about.on_view(move |index| {
        let (Some(ui), Some(notice)) = (weak.upgrade(), licenses::Notice::from_index(index)) else {
            return;
        };
        let lines: Vec<slint::SharedString> = notice.lines().into_iter().map(Into::into).collect();
        let about = ui.global::<About>();
        about.set_lines(ModelRc::new(VecModel::from(lines)));
        about.set_viewing(index);
    });
    about.on_open_source(|| {
        if let Err(error) = shell::open_url(licenses::SOURCE_URL) {
            log::warning(
                "Options",
                &format!("Could not open the source code page: {error}"),
            );
        }
    });
}
