//! Options > Troubleshooting and Content & plugins: the state behind the `Diagnostics` and
//! `ContentInfo` Slint globals and the background work they start. Everything slow (network,
//! hashing, file copies) runs on the tokio runtime or a blocking worker; results come back to
//! the UI thread through `slint::spawn_local`.

use crate::{App, ContentInfo, DiagItem, Diagnostics, Shared, State, set_text};
use generals_online_prototype::{
    Language, app_state,
    controlbar::{self, ControlBarError, ControlBarPro, State as ControlBarState},
    diagnostics::{
        self, Context, DiagnosticsResult, net::Endpoints, report, system::SystemMachine, view,
    },
    integrity::{self, IntegrityResult},
    log, mapcache,
    options_text::{self, Latest},
    patch::PatchDetector,
    process, shell, text,
    version::{self, PatchStatus},
};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// How long "Copied" stays on the button.
const COPIED_FEEDBACK: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Notice {
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyState {
    Idle,
    Copied,
    Failed,
}

struct DiagRun {
    running: bool,
    result: Option<DiagnosticsResult>,
    notice: Option<Notice>,
    abort: Option<tokio::task::AbortHandle>,
    copy: CopyState,
}

/// What a Control Bar Pro change ended with.
enum CbpOutcome {
    Installed(&'static controlbar::Preset),
    Removed(usize),
    GameRunning,
    Failed(ControlBarError),
}

/// All state of the two tabs. `Shared` owns one.
pub struct OptionsState {
    patch: Arc<PatchDetector>,
    control_bar: Arc<ControlBarPro>,
    /// The patch status the home facts show (offline check first, then the GitHub lookup).
    pub patch_status: Option<PatchStatus>,
    /// `data_packs.use_community_data_patch`: a disabled patch never recommends a repair.
    pub patch_enabled: bool,
    patch_page: Option<String>,
    patch_latest: Latest,
    cbp_state: Option<ControlBarState>,
    cbp_busy: bool,
    cbp_message: Option<(String, bool)>,
    game_found: bool,
    integrity: Option<IntegrityResult>,
    diag: DiagRun,
    repair_busy: bool,
    repair_message: Option<(String, bool)>,
    names: Vec<String>,
    launcher_dir: PathBuf,
    copy_timer: Timer,
    /// The game-running flag the actions were last drawn for.
    game_running: bool,
}

impl OptionsState {
    pub fn new(patch: Arc<PatchDetector>, control_bar: Arc<ControlBarPro>) -> Self {
        let launcher_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .unwrap_or_default();
        Self {
            patch,
            control_bar,
            patch_status: None,
            patch_enabled: true,
            patch_page: None,
            patch_latest: Latest::Checking,
            cbp_state: None,
            cbp_busy: false,
            cbp_message: None,
            game_found: false,
            integrity: None,
            diag: DiagRun {
                running: false,
                result: None,
                notice: None,
                abort: None,
                copy: CopyState::Idle,
            },
            repair_busy: false,
            repair_message: None,
            names: report::candidate_names(),
            launcher_dir,
            copy_timer: Timer::default(),
            game_running: false,
        }
    }
}

impl OptionsState {
    /// The patch service (the watcher invalidates its cache and reads the patch file path).
    pub fn patch_detector(&self) -> Arc<PatchDetector> {
        self.patch.clone()
    }

    /// Spec 6.1: the patch is Missing or Unrecognized and turned on (`RequiresRepair`).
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

fn recommended_preset(shared: &Shared) -> &'static controlbar::Preset {
    let (width, height) = shared
        .launcher
        .as_ref()
        .map_or((1920, 1080), |l| (l.options.width, l.options.height));
    controlbar::recommended_preset(width, height)
}

// ------------------------------------------------------------------------------ applying state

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

/// Redraws the diagnostics list, summary and action states.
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
    d.set_can_copy(o.diag.result.is_some() && !o.diag.running);
    d.set_copied(o.diag.copy == CopyState::Copied);
    d.set_copy_failed(o.diag.copy == CopyState::Failed);
    apply_repair(ui, shared);
}

fn apply_repair(ui: &App, shared: &Shared) {
    let o = &shared.options;
    let d = ui.global::<Diagnostics>();
    d.set_repair_busy(o.repair_busy);
    d.set_repair_enabled(!shared.page.game_running);
    let (message, is_error) = o.repair_message.clone().unwrap_or_default();
    d.set_repair_message(set_text(message));
    d.set_repair_message_error(is_error);
}

/// Redraws the Content & plugins tab.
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
    let view = options_text::control_bar_view(
        o.cbp_state.as_ref(),
        recommended_preset(shared),
        o.game_found,
        shared.page.game_running,
        language,
    );
    c.set_cbp_status(set_text(view.status));
    c.set_cbp_tone(view.tone.into());
    c.set_cbp_detail(set_text(view.detail));
    c.set_cbp_install_text(set_text(view.install_text));
    c.set_cbp_install_enabled(view.install_enabled);
    c.set_cbp_uninstall_enabled(view.uninstall_enabled);
    c.set_cbp_busy(o.cbp_busy);
    let (message, is_error) = o.cbp_message.clone().unwrap_or_default();
    c.set_cbp_message(set_text(message));
    c.set_cbp_message_error(is_error);
    match &o.integrity {
        Some(integrity) => {
            let (maps, maps_tone) = options_text::maps_pill(integrity, language);
            c.set_maps_status(set_text(maps));
            c.set_maps_tone(maps_tone.into());
            let (cache, cache_tone) =
                options_text::map_cache_pill(&integrity.zero_hour_map_cache, language);
            c.set_mapcache_status(set_text(cache));
            c.set_mapcache_tone(cache_tone.into());
            c.set_integrity_summary(set_text(options_text::integrity_summary(
                integrity,
                o.patch_status.as_ref().filter(|_| o.patch_enabled),
                language,
            )));
        }
        None => {
            let checking = if language == Language::German {
                "Wird gepr\u{fc}ft"
            } else {
                "Checking"
            };
            c.set_maps_status(checking.into());
            c.set_maps_tone("muted".into());
            c.set_mapcache_status(checking.into());
            c.set_mapcache_tone("muted".into());
            c.set_integrity_summary(Default::default());
        }
    }
    c.set_launcher_dir(set_text(o.launcher_dir.to_string_lossy().into_owned()));
    c.set_documents_dir(set_text(
        shared.paths.documents_data().to_string_lossy().into_owned(),
    ));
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
    crate::prefs_ui::sync_game_state(ui, shared);
}

/// Shows a Community Patch status on the home facts and the Options pills.
fn apply_patch(ui: &App, status: &PatchStatus, enabled: bool, language: Language) {
    let (patch_text, tone) = text::patch_pill(status, language);
    ui.set_patch_text(set_text(patch_text));
    ui.set_patch_tone(tone.into());
    crate::apply_patch_fact(ui, status, enabled, language);
}

// ------------------------------------------------------------------------------ Community Patch

/// The home refresh found the patch by local hash only. An unknown hash is resolved against the
/// GitHub releases (and retried on the next refresh while that fails).
pub fn home_loaded(ui: &App, state: &State, status: PatchStatus, enabled: bool) {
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

/// The patch file changed on disk (the watcher settled): runs the detection again off the UI
/// thread and updates the home fact and the Content tab (spec 6.1).
pub fn patch_file_changed(ui: &App, state: &State) {
    log::info(
        "Community patch",
        "The patch file changed; checking it again",
    );
    spawn_patch_detection(ui, state, false);
}

/// Hashes the patch file (and asks GitHub for an unknown hash) off the UI thread, then updates
/// the pills, the home fact and the Content tab. `with_latest` also looks up the newest release.
fn spawn_patch_detection(ui: &App, state: &State, with_latest: bool) {
    let (detector, runtime, settings_json) = {
        let mut s = state.borrow_mut();
        if with_latest {
            s.options.patch_latest = Latest::Checking;
            apply_content(ui, &s);
        }
        (
            s.options.patch.clone(),
            s.runtime.clone(),
            s.paths.settings_json(),
        )
    };
    let detect = {
        let detector = detector.clone();
        runtime.spawn(async move {
            let result = detector.detect().await;
            let enabled = tokio::task::spawn_blocking(move || {
                app_state::community_patch_enabled_in(&settings_json)
            })
            .await
            .unwrap_or(true);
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
        apply_patch(&ui, &result.status, enabled, s.session.language);
        apply_content(&ui, &s);
    });
    if with_latest {
        let latest = runtime.spawn(async move { detector.latest_available().await });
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

// ------------------------------------------------------------------------------ Options opened

/// The Options view was opened: inspect Control Bar Pro and the integrity, and look up the
/// patch. The anti-cheat inspection has its own entry point in `main.rs`.
pub fn opened(ui: &App, state: &State) {
    let (control_bar, game_dir, documents, runtime) = {
        let s = state.borrow();
        (
            s.options.control_bar.clone(),
            game_folder(&s),
            s.paths.documents_data().to_path_buf(),
            s.runtime.clone(),
        )
    };
    let handle = runtime.spawn_blocking(move || {
        (
            control_bar.inspect(&game_dir),
            integrity::inspect(&game_dir, &documents),
            game_dir.join("W3DZH.big").is_file(),
        )
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok((cbp, integrity, game_found)) = handle.await else {
            return;
        };
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.options.cbp_state = Some(cbp);
        s.options.integrity = Some(integrity);
        s.options.game_found = game_found;
        apply_content(&ui, &s);
    });
    spawn_patch_detection(ui, state, true);
    apply_diagnostics(ui, &state.borrow());
}

// ------------------------------------------------------------------------------ diagnostics

fn diagnostics_context(shared: &Shared) -> Context {
    Context {
        game_dir: game_folder(shared),
        documents_data: shared.paths.documents_data().to_path_buf(),
        launcher_dir: shared.options.launcher_dir.clone(),
        updater: shared.updater.clone(),
        settings_json: shared.paths.settings_json(),
        launcher_json: shared.paths.launcher_json(),
        patch: shared.options.patch.clone(),
        stats: shared.stats.clone(),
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
        s.options.diag.copy = CopyState::Idle;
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
    });
}

fn cancel_diagnostics(state: &State) {
    if let Some(abort) = state.borrow().options.diag.abort.as_ref() {
        abort.abort();
    }
}

/// `BtnCopyDiag_Click`: the report is rebuilt at click time so it carries the newest log lines.
fn copy_report(ui: &App, state: &State) {
    let report_text = {
        let s = state.borrow();
        let Some(result) = s.options.diag.result.as_ref() else {
            return;
        };
        log::info(
            "Diagnostics",
            "Preparing support report with recent launcher logs",
        );
        report::build_report(result, &log::global().recent_for_report(), &s.options.names)
    };
    let outcome = shell::set_clipboard_text(&report_text);
    let mut s = state.borrow_mut();
    match outcome {
        Ok(()) => {
            s.options.diag.copy = CopyState::Copied;
            let (weak, shared) = (ui.as_weak(), state.clone());
            s.options
                .copy_timer
                .start(TimerMode::SingleShot, COPIED_FEEDBACK, move || {
                    let Some(ui) = weak.upgrade() else { return };
                    let mut s = shared.borrow_mut();
                    if s.options.diag.copy == CopyState::Copied {
                        s.options.diag.copy = CopyState::Idle;
                        apply_diagnostics(&ui, &s);
                    }
                });
        }
        Err(error) => {
            log::warning("Diagnostics", &format!("Copy to clipboard failed: {error}"));
            s.options.diag.copy = CopyState::Failed;
        }
    }
    apply_diagnostics(ui, &s);
}

fn open_logs(state: &State) {
    let dir = state.borrow().paths.logs_dir();
    if let Err(error) = shell::open_folder(&dir) {
        log::warning(
            "Diagnostics",
            &format!("Could not open the log folder: {error}"),
        );
    }
}

// ------------------------------------------------------------------------------ map cache

fn repair_map_cache(ui: &App, state: &State) {
    let (documents, runtime, table, language) = {
        let mut s = state.borrow_mut();
        if s.options.repair_busy {
            return;
        }
        let language = s.session.language;
        if s.page.game_running {
            s.options.repair_message = Some((
                options_text::game_running_notice(language).to_owned(),
                false,
            ));
            apply_repair(ui, &s);
            return;
        }
        s.options.repair_busy = true;
        s.options.repair_message = None;
        apply_repair(ui, &s);
        (
            s.paths.documents_data().to_path_buf(),
            s.runtime.clone(),
            s.table.clone(),
            language,
        )
    };
    let handle = runtime.spawn_blocking(move || {
        // Re-checked on the worker: the game may have started since the click.
        if process::is_game_running(table.as_ref()) {
            None
        } else {
            Some(mapcache::repair_locked(&documents))
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = shared.borrow_mut();
            s.options.repair_busy = false;
            s.options.repair_message = Some(match outcome {
                Ok(Some(result)) => {
                    if !result.errors.is_empty() {
                        log::warning("Map cache", &result.errors.join("; "));
                    }
                    options_text::repair_result_text(&result, language)
                }
                Ok(None) => (
                    options_text::game_running_notice(language).to_owned(),
                    false,
                ),
                Err(error) => {
                    log::warning("Map cache", &format!("Repair task failed: {error}"));
                    (
                        options_text::repair_result_text(
                            &mapcache::MapCacheRepairResult {
                                errors: vec![error.to_string()],
                                ..Default::default()
                            },
                            language,
                        )
                        .0,
                        true,
                    )
                }
            });
            apply_repair(&ui, &s);
        }
        // The integrity summary and the diagnostics refresh with the next open or run.
        opened_integrity_only(&ui, &shared);
    });
}

/// Re-reads only the integrity (after a map cache repair).
fn opened_integrity_only(ui: &App, state: &State) {
    let (game_dir, documents, runtime) = {
        let s = state.borrow();
        (
            game_folder(&s),
            s.paths.documents_data().to_path_buf(),
            s.runtime.clone(),
        )
    };
    let handle = runtime.spawn_blocking(move || integrity::inspect(&game_dir, &documents));
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let Ok(integrity) = handle.await else { return };
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.options.integrity = Some(integrity);
        apply_content(&ui, &s);
    });
}

// ------------------------------------------------------------------------------ Control Bar Pro

fn change_control_bar(ui: &App, state: &State, install: bool) {
    let (service, game_dir, preset, runtime, table, language) = {
        let mut s = state.borrow_mut();
        let language = s.session.language;
        if s.options.cbp_busy || s.page.game_running {
            return;
        }
        let preset = recommended_preset(&s);
        s.options.cbp_busy = true;
        s.options.cbp_message = Some((
            options_text::control_bar_busy_text(install, language).to_owned(),
            false,
        ));
        apply_content(ui, &s);
        (
            s.options.control_bar.clone(),
            game_folder(&s),
            preset,
            s.runtime.clone(),
            s.table.clone(),
            language,
        )
    };
    let handle = runtime.spawn(async move {
        // The game must not be running (it holds the .big files open).
        let running = {
            let table = table.clone();
            tokio::task::spawn_blocking(move || process::is_game_running(table.as_ref()))
                .await
                .unwrap_or(false)
        };
        if running {
            return CbpOutcome::GameRunning;
        }
        if install {
            match service.install(&game_dir, preset.id).await {
                Ok(()) => CbpOutcome::Installed(preset),
                Err(error) => CbpOutcome::Failed(error),
            }
        } else {
            let removal =
                tokio::task::spawn_blocking(move || service.remove_managed(&game_dir)).await;
            match removal {
                Ok(Ok(count)) => CbpOutcome::Removed(count),
                Ok(Err(error)) => CbpOutcome::Failed(ControlBarError::Io(error)),
                Err(error) => CbpOutcome::Failed(ControlBarError::Io(std::io::Error::other(error))),
            }
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = shared.borrow_mut();
            s.options.cbp_busy = false;
            s.options.cbp_message = Some(match outcome {
                Ok(CbpOutcome::Installed(preset)) => {
                    log::info("Control Bar Pro", &format!("Installed {}", preset.id));
                    (
                        options_text::control_bar_installed_text(preset, language),
                        false,
                    )
                }
                Ok(CbpOutcome::Removed(count)) => {
                    log::info("Control Bar Pro", &format!("Removed {count} files"));
                    (
                        options_text::control_bar_removed_text(count, language),
                        false,
                    )
                }
                Ok(CbpOutcome::GameRunning) => (
                    options_text::control_bar_view(
                        None,
                        recommended_preset(&s),
                        true,
                        true,
                        language,
                    )
                    .detail,
                    true,
                ),
                Ok(CbpOutcome::Failed(error)) => {
                    log::warning("Control Bar Pro", &format!("Change failed: {error}"));
                    (options_text::control_bar_error_text(&error, language), true)
                }
                Err(error) => {
                    log::warning("Control Bar Pro", &format!("Change task failed: {error}"));
                    (
                        options_text::control_bar_error_text(
                            &ControlBarError::Io(std::io::Error::other(error)),
                            language,
                        ),
                        true,
                    )
                }
            });
            apply_content(&ui, &s);
        }
        // Re-inspect what is on disk now.
        let (service, game_dir, runtime) = {
            let s = shared.borrow();
            (
                s.options.control_bar.clone(),
                game_folder(&s),
                s.runtime.clone(),
            )
        };
        let inspected = runtime
            .spawn_blocking(move || service.inspect(&game_dir))
            .await;
        if let Ok(state) = inspected {
            let mut s = shared.borrow_mut();
            s.options.cbp_state = Some(state);
            apply_content(&ui, &s);
        }
    });
}

// ------------------------------------------------------------------------------ folders

fn open_known_folder(state: &State, kind: &str) {
    let path = {
        let s = state.borrow();
        match kind {
            "game" => game_folder(&s),
            "launcher" => s.options.launcher_dir.clone(),
            "documents" => s.paths.documents_data().to_path_buf(),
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

/// Connects the globals' callbacks.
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
    let (weak, shared) = (ui.as_weak(), state.clone());
    d.on_copy_report(move || {
        if let Some(ui) = weak.upgrade() {
            copy_report(&ui, &shared);
        }
    });
    let shared = state.clone();
    d.on_open_logs(move || open_logs(&shared));
    let (weak, shared) = (ui.as_weak(), state.clone());
    d.on_repair_map_cache(move || {
        if let Some(ui) = weak.upgrade() {
            repair_map_cache(&ui, &shared);
        }
    });

    let c = ui.global::<ContentInfo>();
    let shared = state.clone();
    c.on_open_patch_page(move || open_patch_page(&shared));
    let (weak, shared) = (ui.as_weak(), state.clone());
    c.on_install_cbp(move || {
        if let Some(ui) = weak.upgrade() {
            change_control_bar(&ui, &shared, true);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    c.on_uninstall_cbp(move || {
        if let Some(ui) = weak.upgrade() {
            change_control_bar(&ui, &shared, false);
        }
    });
    let shared = state.clone();
    c.on_open_folder(move |kind| open_known_folder(&shared, kind.as_str()));
}
