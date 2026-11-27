//! The Replays and Maps pages: lists the game's replays and maps with the map thumbnails, and
//! plays or deletes a replay. The files are read and the previews decoded on a worker thread; the
//! images are made on the UI thread, because a Slint image cannot cross threads.

use crate::{App, Library, LibraryRow, State, set_text};
use generals_online_prototype::{
    imports, layout,
    library::{self, Query, ReplayTarget, Row, Sort, Sources},
    log,
    process::SystemSpawner,
    shell, text, tr,
};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;

const REPLAYS: i32 = 0;
const MAPS: i32 = 1;
const AREA: &str = "Library";

thread_local! {
    /// The replays of the shown list, by row: what Play and Delete act on.
    static REPLAYS_SHOWN: RefCell<Vec<ReplayTarget>> = const { RefCell::new(Vec::new()) };
    /// Every row of each page and its UI row, before the search and the filters.
    static LOADED: RefCell<[(Vec<Row>, Vec<LibraryRow>); 2]> = RefCell::default();
    /// The folder Delete moves to the Recycle Bin, by row of the shown Maps list.
    static MAPS_SHOWN: RefCell<Vec<Option<std::path::PathBuf>>> = const { RefCell::new(Vec::new()) };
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
                can_delete: row.deletable.is_some(),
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

/// Starts a replay with the client that plays it, offline and without Easy Anti-Cheat.
fn play(ui: &App, state: &State, index: i32) {
    let Some(target) = shown_replay(index) else {
        return;
    };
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
    match shell::recycle_folder(&folder) {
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

/// Adds replays and maps: each goes into the user data folder of its game (a replay) or of the
/// rail's game (a map), and the page that is open shows them.
pub fn add_files(ui: &App, state: &State, paths: &[std::path::PathBuf]) {
    let Some(sources) = sources(state) else {
        return;
    };
    let documents = state.borrow().paths.documents_data().to_path_buf();
    let mut refused = Vec::new();
    for path in paths {
        let added = match imports::kind_of(path) {
            Some(imports::Kind::Replay) => imports::import_replay(path, |game| {
                library::user_data(&documents, game).join("Replays")
            }),
            Some(imports::Kind::Map) => imports::import_map(path, &sources.user_data.join("Maps")),
            None => Err(imports::ImportError::NotAMap),
        };
        match added {
            Ok(to) => log::info(
                AREA,
                &format!("Added {} as {}", path.display(), to.display()),
            ),
            Err(error) => {
                log::warning(AREA, &format!("Could not add {}: {error}", path.display()));
                refused.push(
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                );
            }
        }
    }
    let library = ui.global::<Library>();
    library.set_message(match refused.as_slice() {
        [] => "".into(),
        names => set_text(tr!(
            sources.language,
            "Not a replay or a map the game can use: {names}",
            names = names.join(", ")
        )),
    });
    match ui.get_launcher_view() {
        2 => load(ui, state, REPLAYS),
        3 => load(ui, state, MAPS),
        _ => {}
    }
}

/// Files dragged onto the window: welcome in the launcher when one of them is a replay, a map,
/// a map folder or a zip file; the open Replays or Maps page then shows where they go. A drop
/// adds them as one batch right after the drop call returns. Dropped elsewhere in the launcher
/// (Overview), they open the page of the first one.
pub fn file_drop(ui: &App, state: &State, drop: crate::drop_target::DropEvent) -> bool {
    use crate::drop_target::DropEvent;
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

    /// Only drags with something the pages add are welcome; the rest show No.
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
