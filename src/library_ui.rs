//! The Replays and Maps pages: lists the game's replays and maps with the map thumbnails, and
//! plays or deletes a replay. The files are read and the previews decoded on a worker thread; the
//! images are made on the UI thread, because a Slint image cannot cross threads.

use crate::{App, Library, LibraryRow, State, set_text};
use generals_online_prototype::{
    delivery::HttpBucket,
    layout, legacy_player,
    library::{self, LegacyInputs, Query, ReplayTarget, Row, Sort, Sources},
    log,
    process::SystemSpawner,
    replays, shell, text, tr,
};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;

const REPLAYS: i32 = 0;
const AREA: &str = "Library";

thread_local! {
    /// The replays of the shown list, by row: what Play and Delete act on.
    static REPLAYS_SHOWN: RefCell<Vec<ReplayTarget>> = const { RefCell::new(Vec::new()) };
    /// Every row of each page and its UI row, before the search and the filters.
    static LOADED: RefCell<[(Vec<Row>, Vec<LibraryRow>); 2]> = RefCell::default();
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

/// Shows the rows of page `page` that its search and its filters let pass.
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
                note: set_text(row.note.clone()),
                tone: row.tone.into(),
                has_preview: preview.is_some(),
                preview: preview.unwrap_or_default(),
                is_replay: row.replay.is_some(),
                can_play: row.playable,
            }
        })
        .collect()
}

/// Loads a page (0 Replays, 1 Maps) on a worker thread and shows it when it is done.
fn load(ui: &App, state: &State, page: i32) {
    let library = ui.global::<Library>();
    let Some(sources) = sources(state) else {
        return;
    };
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
        let rows = if page == REPLAYS {
            library::replay_rows(&sources)
        } else {
            library::map_rows(&sources)
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            let library = ui.global::<Library>();
            let ui_rows = to_ui(&rows);
            LOADED
                .with(|loaded| loaded.borrow_mut()[usize::from(page != REPLAYS)] = (rows, ui_rows));
            apply_filter(&ui, page);
            if page == REPLAYS {
                library.set_replays_state(2);
            } else {
                library.set_maps_state(2);
            }
        });
    });
}

fn shown_replay(index: i32) -> Option<ReplayTarget> {
    let index = usize::try_from(index).ok()?;
    REPLAYS_SHOWN.with(|shown| shown.borrow().get(index).cloned())
}

/// Starts a legacy build's replay through the legacy player. Fetching the build can take a
/// while, so it runs on a worker thread and the page says so meanwhile.
fn play_legacy(ui: &App, state: &State, target: ReplayTarget) {
    let Some(build) = target
        .legacy
        .clone()
        .or_else(|| target.retail.then(|| library::RETAIL_RELEASE.to_owned()))
    else {
        return;
    };
    let s = state.borrow();
    let Some(launcher) = s.launcher.as_ref() else {
        return;
    };
    let language = s.session.language;
    let retail = launcher.retail_dir().to_path_buf();
    let game_folder =
        layout::game_folder(&s.paths, launcher.game, layout::Location::AppData, &retail);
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
                        patch_file: &patch_file,
                        options,
                    },
                )
            })
            .and_then(|plan| {
                monitor
                    .launch(&plan, &SystemSpawner)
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

/// Starts a replay with the client that plays it, offline and without Easy Anti-Cheat.
fn play(ui: &App, state: &State, index: i32) {
    let Some(target) = shown_replay(index) else {
        return;
    };
    if target.legacy.is_some() || target.retail {
        play_legacy(ui, state, target);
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
            &target,
            &game_folder,
            retail,
            launcher.options,
        )
        .and_then(|plan| s.monitor.launch(&plan, &SystemSpawner))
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
    match shell::recycle_file(&target.path) {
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

/// Connects the `Library` global.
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
}
