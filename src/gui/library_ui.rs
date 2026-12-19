//! The Replays and Maps pages: lists the game's replays and maps with the map thumbnails, and
//! plays or deletes a replay. The files are read and the previews decoded on a worker thread, and the
//! images are made on the UI thread, because a Slint image cannot cross threads.

use super::{
    folders::follow_folder_link,
    launcher::launch_open,
    shared::{State, set_text},
    update::dispatch,
};
use crate::{App, Library, LibraryRow};
use genonline_launcher::{
    Language,
    content::{
        imports,
        library::{self, LegacyInputs, Query, ReplayTarget, Row, Sort, Sources},
        replays,
    },
    delivery::{self, DeliveryError, HttpBucket, packs, replays::ReplayIndex},
    game::{
        detect::Game,
        launch::{self, SystemSpawner},
        layout, legacy_player,
        retail_player::{self, RetailExe},
    },
    launcher::main_page::{Event, RuntimeState},
    platform::{
        file_drop::DropEvent,
        log,
        profile::{self, Profile},
        recycle_bin::RecycleBin,
        shell,
        vcruntime::{self, RuntimeAction},
    },
    settings::client,
    text, tr,
    updater::{Cancel, diskspace::SystemFreeSpace},
};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

const REPLAYS: i32 = 0;
const MAPS: i32 = 1;
const AREA: &str = "Library";

thread_local! {
    /// The replays of the shown list, by row: what Play and Delete act on.
    static REPLAYS_SHOWN: RefCell<Vec<ReplayTarget>> = const { RefCell::new(Vec::new()) };
    /// Every row of each page and its UI row, before the search and the filters.
    static LOADED: RefCell<[(Vec<Row>, Vec<LibraryRow>); 2]> = RefCell::default();
    /// Replays and maps being added while a question about a duplicate is open.
    static BATCH: RefCell<Option<Batch>> = const { RefCell::new(None) };
    /// The folder Delete moves to the Recycle Bin, by row of the shown Maps list.
    static MAPS_SHOWN: RefCell<Vec<Option<std::path::PathBuf>>> = const { RefCell::new(Vec::new()) };
    /// The download a replay waits for.
    static DOWNLOAD: RefCell<Option<Cancel>> = const { RefCell::new(None) };
}

/// When a game's replay list was asked for, and the list, `None` when no host had it.
type KeptIndex = (Instant, Option<Arc<ReplayIndex>>);
static REPLAY_INDEXES: Mutex<Option<HashMap<Game, KeptIndex>>> = Mutex::new(None);
/// How long an answer holds, so a new release shows up while the launcher stays open.
const REPLAY_INDEX_AGE: Duration = Duration::from_secs(10 * 60);

/// The kept replay list of `game`, and whether it is recent enough not to ask again.
fn kept_index(game: Game) -> (Option<Arc<ReplayIndex>>, bool) {
    let kept = REPLAY_INDEXES
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match kept.as_ref().and_then(|kept| kept.get(&game)) {
        Some((asked, index)) => (index.clone(), asked.elapsed() < REPLAY_INDEX_AGE),
        None => (None, false),
    }
}

/// Asks the content hosts for the replay list of `game` for this system. Without an answer the last
/// one stays; a system without a target has no list.
fn fetch_index(
    config: &genonline_launcher::settings::config::Delivery,
    game: Game,
) -> Option<Arc<ReplayIndex>> {
    let target = delivery::replays::this_target()?;
    let answer = packs::configured(config)
        .and_then(|(bucket, keys)| delivery::replays::read_index(&bucket, &keys, target, game));
    let index = match answer {
        Ok(index) => Some(Arc::new(index)),
        Err(DeliveryError::NotFound | DeliveryError::NoKey) => None,
        Err(error) => {
            log::warning(AREA, &format!("No replay list: {error}"));
            kept_index(game).0
        }
    };
    REPLAY_INDEXES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .insert(game, (Instant::now(), index.clone()));
    index
}

/// The search and the filters page `page` shows now.
fn query(library: &Library<'_>, page: i32) -> Query {
    if page == REPLAYS {
        Query {
            text: library.get_replays_search().into(),
            playable_only: library.get_replays_playable(),
            within_days: match library.get_replays_period() {
                1 => Some(7),
                2 => Some(30),
                _ => None,
            },
            sort: if library.get_replays_sort() == 1 {
                Sort::Oldest
            } else {
                Sort::Newest
            },
            ..Query::default()
        }
    } else {
        Query {
            text: library.get_maps_search().into(),
            official: match library.get_maps_kind() {
                1 => Some(true),
                2 => Some(false),
                _ => None,
            },
            players: u32::try_from(library.get_maps_players())
                .ok()
                .filter(|index| *index > 0)
                .map(|index| index + 1),
            sort: if library.get_maps_sort() == 1 {
                Sort::Players
            } else {
                Sort::Name
            },
            ..Query::default()
        }
    }
}

fn apply_filter(ui: &App, page: i32) {
    let library = ui.global::<Library>();
    let query = query(&library, page);
    let now = chrono::Local::now().timestamp();
    LOADED.with(|loaded| {
        let loaded = loaded.borrow();
        let (rows, ui_rows) = &loaded[usize::from(page != REPLAYS)];
        let shown = library::select(rows, &query, now);
        let model = ModelRc::new(VecModel::from(
            shown
                .iter()
                .map(|index| ui_rows[*index].clone())
                .collect::<Vec<_>>(),
        ));
        if page == REPLAYS {
            REPLAYS_SHOWN.with(|targets| {
                *targets.borrow_mut() = shown
                    .iter()
                    .filter_map(|index| rows[*index].replay.clone())
                    .collect();
            });
            library.set_replays_total(rows.len() as i32);
            library.set_replays(model);
        } else {
            MAPS_SHOWN.with(|folders| {
                *folders.borrow_mut() = shown
                    .iter()
                    .map(|index| rows[*index].deletable.clone())
                    .collect();
            });
            library.set_maps_total(rows.len() as i32);
            library.set_maps(model);
        }
    });
}

fn sources(state: &State) -> Option<Sources> {
    let s = state.borrow();
    let launcher = s.launcher.as_ref()?;
    let game = launcher.game;
    let retail = launcher.retail_dir().to_path_buf();
    let game_folder = (!retail.as_os_str().is_empty())
        .then(|| layout::game_folder(&s.paths, game, layout::Location::AppData, &retail));
    Some(Sources {
        language: s.session.language,
        game,
        user_data: library::user_data(s.paths.documents_data(), game),
        retail,
        game_folder,
        map_cache: s.paths.client_map_cache(game),
        map_records: s.paths.map_pack_records(game),
        replay_index: kept_index(game).0,
    })
}

fn to_ui(rows: &[Row]) -> Vec<LibraryRow> {
    rows.iter()
        .map(|row| {
            let preview = row.thumbnail.as_ref().map(|small| {
                Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                    &small.rgba,
                    small.width,
                    small.height,
                ))
            });
            LibraryRow {
                title: set_text(row.title.clone()),
                detail: set_text(row.detail.clone()),
                facts: set_text(row.facts.clone()),
                note: set_text(row.note.clone()),
                tone: row.tone.into(),
                has_preview: preview.is_some(),
                preview: preview.unwrap_or_default(),
                is_replay: row.replay.is_some(),
                can_play: row.playable,
                needs_download: row
                    .replay
                    .as_ref()
                    .is_some_and(|replay| !replay.needs.is_empty()),
                can_delete: row.deletable.is_some(),
            }
        })
        .collect()
}

/// Loads a page (0 Replays, 1 Maps) on a worker thread and shows it when it is done.
fn load(ui: &App, state: &State, page: i32) {
    let library = ui.global::<Library>();
    let Some(mut sources) = sources(state) else {
        return;
    };
    let config = state.borrow().updater.delivery.clone();
    let folder = sources
        .user_data
        .join(if page == REPLAYS { "Replays" } else { "Maps" });
    if page == REPLAYS {
        library.set_replays_state(1);
        library.set_replays_folder(set_text(folder.display().to_string()));
    } else {
        library.set_maps_state(1);
        library.set_maps_folder(set_text(folder.display().to_string()));
    }
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        if page != REPLAYS {
            show(weak, page, library::map_rows(&sources));
            return;
        }
        show(weak.clone(), page, library::replay_rows(&sources));
        // The list is asked for after the page shows, so a slow or missing network delays nothing.
        if !kept_index(sources.game).1 {
            let index = fetch_index(&config, sources.game);
            if index != sources.replay_index {
                sources.replay_index = index;
                show(weak, page, library::replay_rows(&sources));
            }
        }
    });
}

/// Shows the loaded rows of a page, from a worker thread.
fn show(ui: slint::Weak<App>, page: i32, rows: Vec<Row>) {
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = ui.upgrade() else { return };
        let library = ui.global::<Library>();
        let ui_rows = to_ui(&rows);
        LOADED.with(|loaded| loaded.borrow_mut()[usize::from(page != REPLAYS)] = (rows, ui_rows));
        apply_filter(&ui, page);
        if page == REPLAYS {
            library.set_replays_state(2);
        } else {
            library.set_maps_state(2);
        }
    });
}

fn shown_replay(index: i32) -> Option<ReplayTarget> {
    let index = usize::try_from(index).ok()?;
    REPLAYS_SHOWN.with(|shown| shown.borrow().get(index).cloned())
}

/// Starts a retail replay in a TheSuperHackers build through the legacy player. Downloading the
/// pinned release can take a while, so it runs on a worker thread and the page says so meanwhile.
fn play_retail(ui: &App, state: &State, target: ReplayTarget) {
    let Some(label) = target.retail.as_ref().map(RetailExe::label) else {
        return;
    };
    let s = state.borrow();
    let Some(launcher) = s.launcher.as_ref() else {
        return;
    };
    let language = s.session.language;
    let game = launcher.game;
    let retail = launcher.retail_dir().to_path_buf();
    let game_folder = layout::game_folder(&s.paths, game, layout::Location::AppData, &retail);
    let user_data = library::user_data(s.paths.documents_data(), game);
    let client_settings = s.paths.client_json();
    let folders = legacy_player::Folders::new(s.paths.local_root());
    let options = launcher.options;
    let monitor = s.monitor.clone();
    ui.global::<Library>().set_message(set_text(tr!(
        language,
        "Getting the {build} client ready…",
        build = label.clone()
    )));
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = library::plan_retail_replay(
            &target,
            &library::RetailInputs {
                folders: &folders,
                game,
                game_folder: &game_folder,
                retail: &retail,
                user_data: &user_data,
                client_settings: Some(&client_settings),
                options,
                fetch: &retail_player::http_fetch,
            },
        )
        .and_then(|plan| {
            monitor
                .launch(&plan, &SystemSpawner, game)
                .map_err(|error| std::io::Error::other(error.to_string()))
        });
        let message = match result {
            Ok(()) => {
                log::info(
                    retail_player::AREA,
                    &format!("Playing {} with {label}", target.path.display()),
                );
                String::new()
            }
            Err(error) => {
                log::error(
                    retail_player::AREA,
                    "The retail replay could not be started",
                    &error,
                );
                tr!(
                    language,
                    "The replay could not be started with the {build} client.",
                    build = label
                )
            }
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<Library>().set_message(set_text(message));
            }
        });
    });
}

/// Whether the Visual C++ runtime (x86) is new enough for the legacy build of `target`, which can need
/// a newer one than the current client. When it is not, the launcher's runtime install starts (it asks
/// for administrator permission), and the page says to press Play again once it is done.
fn legacy_runtime_ready(ui: &App, state: &State, target: &ReplayTarget) -> bool {
    let (needed, language, package) = {
        let s = state.borrow();
        let minimum = &s.updater.game_runtime.minimum_version;
        let Some(needed) = library::legacy_runtime(target, minimum) else {
            return true;
        };
        let package = s.updater.game_runtime.for_this_system().package_version();
        (needed, s.session.language, package)
    };
    let runtime = vcruntime::detect_system(&needed.to_string(), None);
    if !runtime.is_some_and(|status| status.needs_install()) {
        return true;
    }
    let build = target
        .legacy
        .as_ref()
        .map(|(build, _)| build.clone())
        .unwrap_or_default();
    log::info(
        legacy_player::AREA,
        &format!("{build} needs the Visual C++ runtime (x86) {needed} or newer"),
    );
    if package >= needed {
        dispatch(
            ui,
            state,
            Event::RuntimeInstallRequested(RuntimeAction::Install),
        );
    }
    let installing = matches!(state.borrow().page.runtime, RuntimeState::Installing { .. });
    let message = if installing {
        tr!(
            language,
            "The {build} client needs the Microsoft Visual C++ Redistributable (x86) {version} or newer. It is being installed; press Play again when it is done.",
            build,
            version = needed.to_string()
        )
    } else {
        tr!(
            language,
            "The {build} client needs the Microsoft Visual C++ Redistributable (x86) {version} or newer. Install it, then press Play again.",
            build,
            version = needed.to_string()
        )
    };
    ui.global::<Library>().set_message(set_text(message));
    false
}

/// Starts a legacy build's replay through the legacy player. Fetching the build can take a
/// while, so it runs on a worker thread and the page says so meanwhile.
fn play_legacy(ui: &App, state: &State, target: ReplayTarget) {
    let Some((build, _)) = target.legacy.clone() else {
        return;
    };
    let s = state.borrow();
    let Some(launcher) = s.launcher.as_ref() else {
        return;
    };
    let language = s.session.language;
    let game = launcher.game;
    let retail = launcher.retail_dir().to_path_buf();
    let game_folder = layout::game_folder(&s.paths, game, layout::Location::AppData, &retail);
    let user_data = library::user_data(s.paths.documents_data(), game);
    let client_settings = s.paths.client_json();
    let folders = legacy_player::Folders::new(s.paths.local_root());
    let patch_file = s.updater.community_patch.file.clone();
    let options = launcher.options;
    let monitor = s.monitor.clone();
    ui.global::<Library>().set_message(set_text(tr!(
        language,
        "Getting the {build} client ready…",
        build = build.clone()
    )));
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = HttpBucket::new(replays::legacy_base_urls())
            .map_err(|error| std::io::Error::other(error.to_string()))
            .and_then(|bucket| {
                library::plan_legacy_replay(
                    &target,
                    &LegacyInputs {
                        folders: &folders,
                        bucket: &bucket,
                        game_folder: &game_folder,
                        retail: &retail,
                        user_data: &user_data,
                        client_settings: Some(&client_settings),
                        patch_file: &patch_file,
                        options,
                    },
                )
            })
            .and_then(|plan| {
                monitor
                    .launch(&plan, &SystemSpawner, game)
                    .map_err(|error| std::io::Error::other(error.to_string()))
            });
        let message = match result {
            Ok(()) => {
                log::info(
                    legacy_player::AREA,
                    &format!("Playing {} with {build}", target.path.display()),
                );
                String::new()
            }
            Err(error) => {
                log::error(
                    legacy_player::AREA,
                    "The legacy replay could not be started",
                    &error,
                );
                tr!(
                    language,
                    "The replay could not be started with the {build} client.",
                    build = build
                )
            }
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<Library>().set_message(set_text(message));
            }
        });
    });
}

/// Plays the replay of a row, after downloading what it needs.
fn play(ui: &App, state: &State, index: i32) {
    let Some(target) = shown_replay(index) else {
        return;
    };
    if target.needs.is_empty() {
        start(ui, state, &target);
    } else {
        download(ui, state, target);
    }
}

/// Downloads what a replay needs beside the installed versions, then plays it.
fn download(ui: &App, state: &State, target: ReplayTarget) {
    if DOWNLOAD.with(|download| download.borrow().is_some()) || !launch_open(&state.borrow()) {
        return;
    }
    let library = ui.global::<Library>();
    let (language, game, retail, folder, config, runtime) = {
        let s = state.borrow();
        let Some(launcher) = s.launcher.as_ref() else {
            return;
        };
        if launch::is_game_running(s.table.as_ref()) {
            library.set_message(set_text(tr!(
                s.session.language,
                "Close the game and try again."
            )));
            return;
        }
        let (game, retail) = (launcher.game, launcher.retail_dir().to_path_buf());
        (
            s.session.language,
            game,
            retail.clone(),
            layout::game_folder(&s.paths, game, layout::Location::AppData, &retail),
            s.updater.delivery.clone(),
            s.runtime.clone(),
        )
    };
    let name = library::needed_releases(&target.needs);
    let cancel = Cancel::new();
    DOWNLOAD.with(|download| *download.borrow_mut() = Some(cancel.clone()));
    library.set_downloading(true);
    library.set_message(set_text(tr!(language, "Downloading {name}…", name)));
    log::info(AREA, &format!("Downloading {name} for a replay"));
    let (sender, mut receiver) = tokio::sync::watch::channel((0u64, 0u64));
    let (needs, root) = (target.needs.clone(), folder.clone());
    let task = runtime.spawn_blocking(move || {
        let (bucket, keys) = packs::configured(&config)?;
        delivery::replays::install(
            &bucket,
            &keys,
            game,
            &needs,
            &delivery::Target {
                root: &root,
                floor: 0,
                retail: Some(&retail),
                inside_retail: false,
                space: &SystemFreeSpace,
            },
            &cancel,
            &|done, total| {
                let _ = sender.send((done, total));
            },
        )
    });
    let (weak, shown) = (ui.as_weak(), name.clone());
    let _ = slint::spawn_local(async move {
        while receiver.changed().await.is_ok() {
            let (done, total) = *receiver.borrow_and_update();
            let Some(ui) = weak.upgrade() else { return };
            let library = ui.global::<Library>();
            if total > 0 && library.get_downloading() {
                let percent = (done.min(total) * 100 / total).to_string();
                library.set_message(set_text(tr!(
                    language,
                    "Downloading {name}… {percent}%",
                    name = shown.clone(),
                    percent
                )));
            }
        }
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        DOWNLOAD.with(|download| *download.borrow_mut() = None);
        let Some(ui) = weak.upgrade() else { return };
        let library = ui.global::<Library>();
        library.set_downloading(false);
        library.set_message("".into());
        let failure = match outcome {
            Ok(Ok(())) => {
                log::info(AREA, &format!("Downloaded {name}"));
                None
            }
            Ok(Err(DeliveryError::Cancelled)) => None,
            Ok(Err(error)) => Some(text::delivery_error_text(&error, language)),
            Err(error) => Some(error.to_string()),
        };
        if let Some(failure) = failure {
            log::warning(AREA, &format!("Could not download {name}: {failure}"));
            library.set_message(set_text(failure));
            return;
        }
        load(&ui, &state, REPLAYS);
        // What came in is there now. A cancelled download leaves the replay as it was, and a player
        // who went to another page is not thrown into a game.
        if let Some(target) = target.with_downloads(&folder, game)
            && ui.get_launcher_view() == 2
        {
            start(&ui, &state, &target);
        }
    });
}

/// Starts a replay with the client that plays it, offline and without Easy Anti-Cheat.
fn start(ui: &App, state: &State, target: &ReplayTarget) {
    if !launch_open(&state.borrow()) || !follow_folder_link(ui, state) {
        return;
    }
    {
        let mut s = state.borrow_mut();
        let s = &mut *s;
        if let Some(launcher) = s.launcher.as_mut() {
            launcher.reread_options(&s.paths, &s.game_args);
        }
    }
    if target.legacy.is_some() {
        if legacy_runtime_ready(ui, state, target) {
            play_legacy(ui, state, target.clone());
        }
        return;
    }
    if target.retail.is_some() {
        play_retail(ui, state, target.clone());
        return;
    }
    let result = {
        let s = state.borrow();
        let Some(launcher) = s.launcher.as_ref() else {
            return;
        };
        let retail = launcher.retail_dir();
        let game_folder =
            layout::game_folder(&s.paths, launcher.game, layout::Location::AppData, retail);
        library::plan_replay(
            launcher.game,
            target,
            &game_folder,
            retail,
            s.paths.local_root(),
            client::read_data_include(&s.paths.client_json()).as_deref(),
            launcher.options,
        )
        .and_then(|plan| s.monitor.launch(&plan, &SystemSpawner, launcher.game))
        .inspect(|_| library::mark_played(&game_folder, target))
        .map_err(|error| {
            log::error(AREA, "The replay could not be started", &error);
            text::HomeError::launch(&error, s.session.language).body
        })
    };
    let library = ui.global::<Library>();
    match result {
        Ok(()) => {
            log::info(AREA, &format!("Playing {}", target.path.display()));
            library.set_message("".into());
        }
        Err(message) => library.set_message(set_text(message)),
    }
}

/// Moves a replay to the Recycle Bin (the page asked first) and lists the replays again.
fn delete(ui: &App, state: &State, index: i32) {
    let Some(target) = shown_replay(index) else {
        return;
    };
    let language = state.borrow().session.language;
    let library = ui.global::<Library>();
    match profile::Active::recycle_bin().recycle_file(&target.path) {
        Ok(()) => {
            log::info(
                AREA,
                &format!("Moved {} to the Recycle Bin", target.path.display()),
            );
            library.set_message("".into());
        }
        Err(error) => {
            log::warning(
                AREA,
                &format!("Could not delete {}: {error}", target.path.display()),
            );
            library.set_message(set_text(tr!(
                language,
                "The replay could not be moved to the Recycle Bin."
            )));
        }
    }
    load(ui, state, REPLAYS);
}

/// Moves a map of the player's, its whole folder, to the Recycle Bin (the page asked first) and
/// lists the maps again. Official and quick match maps have no folder to delete.
fn delete_map(ui: &App, state: &State, index: i32) {
    let Some(folder) = usize::try_from(index)
        .ok()
        .and_then(|index| MAPS_SHOWN.with(|shown| shown.borrow().get(index).cloned().flatten()))
    else {
        return;
    };
    let language = state.borrow().session.language;
    let library = ui.global::<Library>();
    match profile::Active::recycle_bin().recycle_folder(&folder) {
        Ok(()) => {
            log::info(
                AREA,
                &format!("Moved {} to the Recycle Bin", folder.display()),
            );
            library.set_message("".into());
        }
        Err(error) => {
            log::warning(
                AREA,
                &format!("Could not delete {}: {error}", folder.display()),
            );
            library.set_message(set_text(tr!(
                language,
                "The map could not be moved to the Recycle Bin."
            )));
        }
    }
    load(ui, state, MAPS);
}

/// Replays and maps being added: each read and checked, then the player answers for those that
/// are already there, and only then is anything written.
#[derive(Default)]
struct Batch {
    /// Each one, with the answer for its duplicate once given.
    items: Vec<(imports::Prepared, Option<imports::Choice>)>,
    /// Already there with the same name and content: skipped without a question.
    identical: usize,
    /// The names of the files that are no replay or map.
    refused: Vec<String>,
}

/// What a batch did, for the result line.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tally {
    added: usize,
    replaced: usize,
    skipped: usize,
}

impl Batch {
    fn push(&mut self, prepared: imports::Prepared) {
        if matches!(prepared.duplicate(), Some(imports::Duplicate::Identical(_))) {
            log::info(
                AREA,
                &format!("{} is already there; skipped", prepared.name()),
            );
            self.identical += 1;
        } else {
            self.items.push((prepared, None));
        }
    }

    fn open(&self) -> impl Iterator<Item = usize> + '_ {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, (prepared, choice))| prepared.duplicate().is_some() && choice.is_none())
            .map(|(index, _)| index)
    }

    /// The answer for the first open question, or with `all` for every open one.
    fn answer(&mut self, choice: imports::Choice, all: bool) {
        let open: Vec<usize> = self.open().collect();
        for index in open.into_iter().take(if all { usize::MAX } else { 1 }) {
            self.items[index].1 = Some(choice);
        }
    }

    /// Writes everything as answered, and `remove` takes what Replace puts aside. A file that fails
    /// joins the refused ones.
    fn finish(
        self,
        remove: impl Fn(&std::path::Path) -> std::io::Result<()>,
    ) -> (Tally, Vec<String>) {
        let mut tally = Tally {
            skipped: self.identical,
            ..Tally::default()
        };
        let mut refused = self.refused;
        for (prepared, choice) in self.items {
            let name = prepared.name().to_owned();
            let choice = choice.unwrap_or(imports::Choice::Skip);
            match prepared.apply(choice, &remove) {
                Ok(imports::Outcome::Added(to)) => {
                    log::info(AREA, &format!("Added {name} as {}", to.display()));
                    tally.added += 1;
                }
                Ok(imports::Outcome::Replaced(to)) => {
                    log::info(AREA, &format!("Replaced {name} with {}", to.display()));
                    tally.replaced += 1;
                }
                Ok(imports::Outcome::Skipped) => tally.skipped += 1,
                Err(error) => {
                    log::warning(AREA, &format!("Could not add {name}: {error}"));
                    refused.push(name);
                }
            }
        }
        (tally, refused)
    }
}

/// Adds replays and maps: each goes into the user data folder of its game (a replay) or of the
/// rail's game (a map), and the page that is open shows them. One already there is asked about
/// first (Replace, Keep both, Skip), and one that is identical is skipped.
pub fn add_files(ui: &App, state: &State, paths: &[std::path::PathBuf]) {
    let Some(sources) = sources(state) else {
        return;
    };
    let documents = state.borrow().paths.documents_data().to_path_buf();
    let maps = sources.user_data.join("Maps");
    BATCH.with(|batch| {
        let mut batch = batch.borrow_mut();
        let batch = batch.get_or_insert_with(Batch::default);
        for path in paths {
            let prepared = match imports::kind_of(path) {
                Some(imports::Kind::Replay) => imports::prepare_replay(path, |game| {
                    library::user_data(&documents, game).join("Replays")
                }),
                Some(imports::Kind::Map) => imports::prepare_map(path, &maps),
                None => Err(imports::ImportError::NotAMap),
            };
            match prepared {
                Ok(prepared) => batch.push(prepared),
                Err(error) => {
                    log::warning(AREA, &format!("Could not add {}: {error}", path.display()));
                    batch.refused.push(
                        path.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    );
                }
            }
        }
    });
    next_question(ui, state);
}

/// Asks about the next duplicate of the batch, or writes the batch once all are answered.
fn next_question(ui: &App, state: &State) {
    let Some(language) = sources(state).map(|sources| sources.language) else {
        return;
    };
    let library = ui.global::<Library>();
    let question = BATCH.with(|batch| {
        let batch = batch.borrow();
        let batch = batch.as_ref()?;
        let left = batch.open().count();
        let (prepared, _) = &batch.items[batch.open().next()?];
        let name = prepared.name();
        let text = match (prepared.duplicate()?, prepared.is_replay()) {
            (imports::Duplicate::SameName(_), true) => tr!(
                language,
                "A replay named “{name}” is already there, with other content.",
                name
            ),
            (imports::Duplicate::SameName(_), false) => tr!(
                language,
                "A map named “{name}” is already there, with other content.",
                name
            ),
            (duplicate, true) => tr!(
                language,
                "“{name}” is the same replay as “{other}”, which is already there.",
                name,
                other = duplicate.existing_name()
            ),
            (duplicate, false) => tr!(
                language,
                "“{name}” is the same map as “{other}”, which is already there.",
                name,
                other = duplicate.existing_name()
            ),
        };
        Some((text, left))
    });
    match question {
        Some((text, left)) => {
            library.set_question(set_text(text));
            library.set_questions_left(i32::try_from(left).unwrap_or(i32::MAX));
        }
        None => {
            library.set_question("".into());
            library.set_answer_all(false);
            finish_batch(ui, state, language);
        }
    }
}

/// The player answered the question: 0 Replace, 1 Keep both, 2 Skip.
fn answer(ui: &App, state: &State, answer: i32) {
    let choice = match answer {
        0 => imports::Choice::Replace,
        1 => imports::Choice::KeepBoth,
        _ => imports::Choice::Skip,
    };
    let all = ui.global::<Library>().get_answer_all();
    BATCH.with(|batch| {
        if let Some(batch) = batch.borrow_mut().as_mut() {
            batch.answer(choice, all);
        }
    });
    next_question(ui, state);
}

fn finish_batch(ui: &App, state: &State, language: Language) {
    let Some(batch) = BATCH.with(|batch| batch.borrow_mut().take()) else {
        return;
    };
    let nothing = batch.items.is_empty() && batch.identical == 0;
    // What Replace puts aside goes to the Recycle Bin, as Delete does.
    let bin = profile::Active::recycle_bin();
    let (tally, refused) = batch.finish(|path| {
        if path.is_dir() {
            bin.recycle_folder(path)
        } else {
            bin.recycle_file(path)
        }
    });
    let mut lines = Vec::new();
    if !nothing {
        lines.push(tr!(
            language,
            "Added {added}, replaced {replaced}, skipped {skipped}.",
            added = tally.added.to_string(),
            replaced = tally.replaced.to_string(),
            skipped = tally.skipped.to_string()
        ));
    }
    if !refused.is_empty() {
        lines.push(tr!(
            language,
            "Not a replay or a map the game can use: {names}",
            names = refused.join(", ")
        ));
    }
    ui.global::<Library>()
        .set_message(set_text(lines.join(" ")));
    match ui.get_launcher_view() {
        2 => load(ui, state, REPLAYS),
        3 => load(ui, state, MAPS),
        _ => {}
    }
}

/// Files dragged onto the window: welcome in the launcher when one of them is a replay, a map,
/// a map folder or a zip file, and the open Replays or Maps page then shows where they go. A drop
/// adds them as one batch right after the drop call returns. Dropped elsewhere in the launcher
/// (Play), they open the page of the first one.
pub fn file_drop(ui: &App, state: &State, drop: DropEvent) -> bool {
    let library = ui.global::<Library>();
    match drop {
        DropEvent::Hovered(paths) => {
            // Busy (a dialog holds the state): not now.
            let in_launcher = state.try_borrow().is_ok_and(|s| s.launcher.is_some());
            let welcome = in_launcher && accepts(&paths);
            library.set_dropping(welcome && matches!(ui.get_launcher_view(), 2 | 3));
            welcome
        }
        DropEvent::Cancelled => {
            library.set_dropping(false);
            false
        }
        DropEvent::Dropped(paths) => {
            library.set_dropping(false);
            let (weak, shared) = (ui.as_weak(), state.clone());
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                let Some(ui) = weak.upgrade() else { return };
                log::info(AREA, &format!("{} file(s) dropped", paths.len()));
                if !matches!(ui.get_launcher_view(), 2 | 3) {
                    ui.set_launcher_view(drop_page(&paths));
                }
                add_files(&ui, &shared, &paths);
            });
            true
        }
    }
}

/// A drag is welcome when one of its paths is something the pages add.
fn accepts(paths: &[std::path::PathBuf]) -> bool {
    paths.iter().any(|path| imports::kind_of(path).is_some())
}

/// The page dropped files open when they land outside Replays and Maps: Replays when the first
/// one is a replay, else Maps.
fn drop_page(paths: &[std::path::PathBuf]) -> i32 {
    match paths.first().and_then(|path| imports::kind_of(path)) {
        Some(imports::Kind::Replay) => 2,
        _ => 3,
    }
}

/// The file picker of Add: replays on the Replays page, maps (a map file or a zip file) on Maps.
fn pick_files(ui: &App, state: &State, page: i32) {
    let dialog = if page == REPLAYS {
        rfd::FileDialog::new().add_filter("Replays", &["rep"])
    } else {
        rfd::FileDialog::new().add_filter("Maps", &["map", "zip"])
    };
    if let Some(paths) = dialog.pick_files() {
        add_files(ui, state, &paths);
    }
}

fn open_folder(state: &State, page: i32) {
    let Some(sources) = sources(state) else {
        return;
    };
    let folder = sources
        .user_data
        .join(if page == REPLAYS { "Replays" } else { "Maps" });
    if let Err(error) = shell::open_folder(&folder) {
        log::warning(
            AREA,
            &format!("Could not open {}: {error}", folder.display()),
        );
    }
}

pub fn wire(ui: &App, state: &State) {
    let library = ui.global::<Library>();
    let (weak, shared) = (ui.as_weak(), state.clone());
    library.on_opened(move |page| {
        if let Some(ui) = weak.upgrade() {
            ui.global::<Library>().set_message("".into());
            load(&ui, &shared, page);
        }
    });
    let shared = state.clone();
    library.on_open_folder(move |page| open_folder(&shared, page));
    let (weak, shared) = (ui.as_weak(), state.clone());
    library.on_delete_map(move |index| {
        if let Some(ui) = weak.upgrade() {
            delete_map(&ui, &shared, index);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    library.on_add(move |page| {
        if let Some(ui) = weak.upgrade() {
            pick_files(&ui, &shared, page);
        }
    });
    let weak = ui.as_weak();
    library.on_filter(move |page| {
        if let Some(ui) = weak.upgrade() {
            apply_filter(&ui, page);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    library.on_play(move |index| {
        if let Some(ui) = weak.upgrade() {
            play(&ui, &shared, index);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    library.on_delete(move |index| {
        if let Some(ui) = weak.upgrade() {
            delete(&ui, &shared, index);
        }
    });
    library.on_cancel_download(|| {
        DOWNLOAD.with(|download| {
            if let Some(cancel) = download.borrow().as_ref() {
                cancel.cancel();
            }
        });
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    library.on_answer(move |choice| {
        if let Some(ui) = weak.upgrade() {
            answer(&ui, &shared, choice);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Files dropped outside Replays and Maps open the page of the first one.
    #[test]
    fn a_drop_elsewhere_opens_the_page_of_the_first_file() {
        assert_eq!(
            drop_page(&[PathBuf::from("a.rep"), PathBuf::from("b.map")]),
            2
        );
        assert_eq!(drop_page(&[PathBuf::from("b.MAP")]), 3);
        assert_eq!(drop_page(&[PathBuf::from("pack.zip")]), 3);
        assert_eq!(drop_page(&[PathBuf::from("notes.txt")]), 3);
    }

    /// A batch asks only about real duplicates, writes nothing before the answers, applies an
    /// "apply to all" answer to every open question, and counts what it did.
    #[test]
    fn a_batch_asks_about_duplicates_and_counts_what_it_did() {
        let dir = tempfile::tempdir().unwrap();
        let maps = dir.path().join("Maps");
        let write = |path: PathBuf, bytes: &[u8]| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        write(maps.join(r"A\A.map"), b"CkMp old a");
        write(maps.join(r"B\B.map"), b"CkMp bbbbb");
        let incoming = dir.path().join("in");
        write(incoming.join("A.map"), b"CkMp new a"); // same name, other content
        write(incoming.join("B.map"), b"CkMp bbbbb"); // identical
        write(incoming.join("C.map"), b"CkMp bbbbb"); // the content of B, another name
        write(incoming.join("D.map"), b"CkMp fresh"); // new
        let mut batch = Batch::default();
        for name in ["A", "B", "C", "D"] {
            batch.push(imports::prepare_map(&incoming.join(format!("{name}.map")), &maps).unwrap());
        }
        assert_eq!(batch.identical, 1);
        assert_eq!(batch.open().count(), 2, "A and C are asked about");
        assert!(
            !maps.join("D").exists(),
            "nothing is written before the answers"
        );
        batch.answer(imports::Choice::Skip, false);
        assert_eq!(batch.open().count(), 1);
        batch.answer(imports::Choice::Replace, true);
        assert_eq!(batch.open().count(), 0);
        let removed = RefCell::new(Vec::new());
        let (tally, refused) = batch.finish(|path| {
            removed.borrow_mut().push(path.to_path_buf());
            std::fs::remove_dir_all(path)
        });
        assert_eq!(
            tally,
            Tally {
                added: 1,
                replaced: 1,
                skipped: 2
            }
        );
        assert!(refused.is_empty());
        assert_eq!(*removed.borrow(), [maps.join("B")]);
        assert_eq!(std::fs::read(maps.join(r"A\A.map")).unwrap(), b"CkMp old a");
        assert!(maps.join(r"C\C.map").is_file() && maps.join(r"D\D.map").is_file());
    }

    /// Only drags with something the pages add are welcome, and the rest show No.
    #[test]
    fn a_drag_is_welcome_with_a_replay_or_a_map() {
        assert!(accepts(&[
            PathBuf::from("notes.txt"),
            PathBuf::from("a.rep")
        ]));
        assert!(accepts(&[PathBuf::from("pack.ZIP")]));
        assert!(!accepts(&[
            PathBuf::from("notes.txt"),
            PathBuf::from("setup.exe")
        ]));
        assert!(!accepts(&[]));
    }
}
