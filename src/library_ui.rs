//! The Replays and Maps pages: lists the game's replays and maps with the map thumbnails. The
//! files are read and the previews decoded on a worker thread; the images are made on the UI
//! thread, because a Slint image cannot cross threads.

use crate::{App, Library, LibraryRow, State, set_text};
use generals_online_prototype::{
    layout,
    library::{self, Row, Sources},
    shell,
};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

const REPLAYS: i32 = 0;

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

fn to_ui(rows: Vec<Row>) -> Vec<LibraryRow> {
    rows.into_iter()
        .map(|row| {
            let preview = row.thumbnail.as_ref().map(|small| {
                Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                    &small.rgba,
                    small.width,
                    small.height,
                ))
            });
            LibraryRow {
                title: set_text(row.title),
                detail: set_text(row.detail),
                note: set_text(row.note),
                tone: row.tone.into(),
                has_preview: preview.is_some(),
                preview: preview.unwrap_or_default(),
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
            let model = ModelRc::new(VecModel::from(to_ui(rows)));
            if page == REPLAYS {
                library.set_replays(model);
                library.set_replays_state(2);
            } else {
                library.set_maps(model);
                library.set_maps_state(2);
            }
        });
    });
}

fn open_folder(state: &State, page: i32) {
    let Some(sources) = sources(state) else {
        return;
    };
    let folder = sources
        .user_data
        .join(if page == REPLAYS { "Replays" } else { "Maps" });
    if let Err(error) = shell::open_folder(&folder) {
        generals_online_prototype::log::warning(
            "Library",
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
            load(&ui, &shared, page);
        }
    });
    let shared = state.clone();
    library.on_open_folder(move |page| open_folder(&shared, page));
}
