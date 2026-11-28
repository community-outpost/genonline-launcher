//! Options > Gameplay, Display, Audio and Social: the glue between the `Prefs` Slint global and
//! the view-model in `settings::options`. The model owns every rule (presets, dirty tracking,
//! Defaults and Undo, the write-back); this module loads it when Options opens, forwards edits,
//! writes the result of an Apply and refreshes the launch options.

use crate::{App, PrefValues, Prefs, Shared, State, options_ui, set_text};
use generals_online_prototype::{
    display, log, options_text, pref_values, process,
    settings::{
        json::LauncherSettingsFile,
        options::{
            self, ApplyError, DisplayFacts, Files, Id, Launch, OptionsModel, Page, Scope,
            load_from_files,
        },
    },
    shell,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

/// Colour family of the line in the action bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Green,
    Danger,
}

impl Tone {
    fn name(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Danger => "danger",
        }
    }
}

pub struct PrefsState {
    /// `None` until Options is opened for the first time.
    model: Option<OptionsModel>,
    /// The result of the last Apply; cleared by the next edit.
    message: Option<(String, Tone)>,
    /// The connection the stats probe settled on.
    network: Option<(i32, bool)>,
    /// The resolutions of the display, read once.
    display: Option<DisplayFacts>,
    /// The game-running flag the page was last drawn for.
    game_running: bool,
}

impl PrefsState {
    pub fn new() -> Self {
        Self {
            model: None,
            message: None,
            network: None,
            display: None,
            game_running: false,
        }
    }
}

/// The stats probe found a working connection: remember it for the next save.
pub fn note_network_selection(shared: &mut Shared, http_version: i32, alternative: bool) {
    shared.prefs.network = Some((http_version, alternative));
}

/// Which client files Apply writes, from the clients installed: the legacy client's settings.json
/// and our client's settings.client.json. With neither found, both, so nothing set here is lost.
fn client_files(legacy: bool, ours: bool) -> (bool, bool) {
    if legacy || ours {
        (legacy, ours)
    } else {
        (true, true)
    }
}

fn files(shared: &Shared) -> Files {
    use generals_online_prototype::{detect::Game, layout, settings::json::Channel, version};
    let legacy = shared
        .session
        .folder(Game::ZeroHour)
        .is_some_and(|dir| version::legacy_client_installed(&dir, &shared.updater));
    let ours = [Game::ZeroHour, Game::Generals].into_iter().any(|game| {
        shared.session.folder(game).is_some_and(|retail| {
            [Channel::Live, Channel::Test].into_iter().any(|channel| {
                layout::installed_client_folder(&shared.paths, game, &retail, channel).is_some()
            })
        })
    });
    let (write_settings_json, write_client_json) = client_files(legacy, ours);
    Files {
        write_settings_json,
        settings_json: shared.paths.settings_json(),
        // The settings are global: the page shows the client that Play starts and writes the file
        // of each installed client and the Options.ini of every installed game.
        client_json: write_client_json.then(|| shared.paths.client_json()),
        read_client: shared
            .launcher
            .as_ref()
            .is_some_and(|launcher| launcher.runs_new_client(&shared.paths)),
        other_options_ini: other_options_inis(&shared.paths, shared.session.game),
        launcher_json: shared.paths.launcher_json(),
        options_ini: crate::game_paths(shared).options_ini(),
    }
}

/// The Options.ini of each game other than `selected` whose user data folder exists: Apply writes
/// the same keys there, while the page reads the selected game's own file.
fn other_options_inis(
    paths: &generals_online_prototype::paths::AppPaths,
    selected: generals_online_prototype::detect::Game,
) -> Vec<std::path::PathBuf> {
    use generals_online_prototype::detect::Game;
    [Game::ZeroHour, Game::Generals]
        .into_iter()
        .filter(|game| *game != selected)
        .map(|game| paths.for_game(game).options_ini())
        .filter(|path| path.parent().is_some_and(std::path::Path::is_dir))
        .collect()
}

/// The page opened: reads the three files into a fresh model.
pub fn opened(ui: &App, state: &State) {
    let mut s = state.borrow_mut();
    if load(&mut s) {
        s.prefs.message = None;
        push(ui, &s);
    }
}

/// The settings files may have changed: a page without unsaved edits shows them again, and a
/// page with edits keeps them for Apply to check (D10).
pub fn reload_if_clean(ui: &App, state: &State) {
    let Ok(mut s) = state.try_borrow_mut() else {
        return;
    };
    let clean = s
        .prefs
        .model
        .as_ref()
        .is_some_and(|model| !model.has_unsaved_changes());
    if clean && load(&mut s) {
        push(ui, &s);
    }
}

/// Reads the three files into a fresh model. False when the launcher settings are not loaded.
fn load(s: &mut Shared) -> bool {
    let Some(launcher) = s.launcher.as_ref() else {
        return false;
    };
    let launch = Launch {
        windowed: launcher.options.windowed,
        width: launcher.options.width,
        height: launcher.options.height,
    };
    let facts = s
        .prefs
        .display
        .get_or_insert_with(|| DisplayFacts {
            native: display::native_resolution(),
            supported: display::supported_resolutions(),
        })
        .clone();
    let (model, problems) = load_from_files(&files(s), launch, &facts);
    for problem in problems {
        log::warning("Settings", &problem);
    }
    s.prefs.model = Some(model);
    true
}

/// Called after every page event: the notice follows the game starting or stopping.
pub fn sync_game_state(ui: &App, shared: &mut Shared) {
    if shared.prefs.game_running == shared.page.game_running {
        return;
    }
    shared.prefs.game_running = shared.page.game_running;
    push(ui, shared);
}

/// The language changed: redraws the texts the Rust side derives from the model.
pub fn language_changed(ui: &App, shared: &Shared) {
    push(ui, shared);
}

/// Writes the model and the derived flags into the `Prefs` global.
fn push(ui: &App, shared: &Shared) {
    let Some(model) = shared.prefs.model.as_ref() else {
        return;
    };
    let language = shared.session.language;
    let prefs = ui.global::<Prefs>();
    prefs.set_v(pref_values!(PrefValues, model));
    let labels: Vec<SharedString> = model
        .resolutions()
        .iter()
        .map(|&(w, h)| SharedString::from(options::resolution_label(w, h)))
        .collect();
    prefs.set_resolutions(ModelRc::new(VecModel::from(labels)));
    let changed = model.changed_pages();
    prefs.set_has_changes(model.has_unsaved_changes());
    prefs.set_changed_pages(set_text(options_text::changed_pages_text(
        &changed, language,
    )));
    prefs.set_page_dirty(ModelRc::new(VecModel::from(
        Page::ALL
            .iter()
            .map(|page| changed.contains(page))
            .collect::<Vec<_>>(),
    )));
    prefs.set_can_undo(model.can_undo());
    prefs.set_read_only(shared.page.game_running);
    let (notice, tone) = if let Some((text, tone)) = &shared.prefs.message {
        (text.clone(), tone.name())
    } else if shared.page.game_running {
        (
            options_text::settings_game_running(language).to_owned(),
            "tan",
        )
    } else if model.settings_unreadable() {
        (
            options_text::settings_unreadable(language).to_owned(),
            "tan",
        )
    } else {
        (String::new(), "muted")
    };
    prefs.set_notice(set_text(notice));
    prefs.set_notice_tone(tone.into());
    prefs.set_replay_dir(set_text(
        crate::game_paths(shared)
            .documents_data()
            .join("Replays")
            .to_string_lossy()
            .into_owned(),
    ));
}

/// Runs an edit on the model, then redraws.
fn edit(ui: &App, state: &State, change: impl FnOnce(&mut OptionsModel)) {
    let mut s = state.borrow_mut();
    let Some(model) = s.prefs.model.as_mut() else {
        return;
    };
    change(model);
    s.prefs.message = None;
    push(ui, &s);
}

/// "Apply": launcher.json, settings.json and Options.ini, then the launch options follow.
fn apply(ui: &App, state: &State) {
    let mut guard = state.borrow_mut();
    let s = &mut *guard;
    let language = s.session.language;
    let files = files(s);
    // The page state flag is up to one second old: look again before writing.
    let running = s.page.game_running || process::is_game_running(s.table.as_ref());
    let Some(model) = s.prefs.model.as_mut() else {
        return;
    };
    let outcome = if running {
        None
    } else {
        Some(model.apply(&files, s.prefs.network))
    };
    match outcome {
        None => {
            s.prefs.message = Some((
                options_text::settings_game_running(language).to_owned(),
                Tone::Danger,
            ));
        }
        Some(Ok(applied)) => {
            log::info("Settings", "Applied settings across all pages");
            s.prefs.message = Some((
                options_text::settings_saved(language).to_owned(),
                Tone::Green,
            ));
            if let Some(launcher) = s.launcher.as_mut() {
                // `LaunchOptions` follows what was saved, command-line overrides included.
                launcher.options.windowed = applied.windowed;
                launcher.options.width = applied.width;
                launcher.options.height = applied.height;
                if let Ok(saved) = LauncherSettingsFile::load_or_create(&files.launcher_json) {
                    launcher.launcher = saved;
                }
            }
            // Control Bar Pro follows the game resolution.
            options_ui::apply_content(ui, s);
        }
        Some(Err(ApplyError::ChangedByGame(keys))) => {
            s.prefs.message = Some((
                options_text::settings_changed_by_game(&keys, language),
                Tone::Danger,
            ));
        }
        Some(Err(error)) => {
            log::warning("Settings", &format!("Applying settings failed: {error}"));
            s.prefs.message = Some((
                options_text::settings_save_failed(&error, language),
                Tone::Danger,
            ));
        }
    }
    push(ui, s);
}

fn open_replays(state: &State) {
    let dir = crate::game_paths(&state.borrow())
        .documents_data()
        .join("Replays");
    let opened = std::fs::create_dir_all(&dir).and_then(|()| shell::open_folder(&dir));
    if let Err(error) = opened {
        log::warning(
            "Settings",
            &format!("The replay folder could not be opened: {error}"),
        );
    }
}

/// Connects the `Prefs` callbacks.
/// Wires the `Reconcile` global: the settings reconciliation shown in Options.
pub fn wire_reconcile(_ui: &App, _state: &State) {}

pub fn wire(ui: &App, state: &State) {
    let prefs = ui.global::<Prefs>();

    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_set_text(move |id, text| {
        let (Some(ui), Some(id)) = (weak.upgrade(), Id::from_name(&id)) else {
            return;
        };
        edit(&ui, &shared, |model| model.set_text(id, &text));
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_commit_text(move |id| {
        let (Some(ui), Some(id)) = (weak.upgrade(), Id::from_name(&id)) else {
            return;
        };
        // Leaving a box untouched must not clear the saved-message: only a blank box is edited.
        let blank = shared
            .borrow()
            .prefs
            .model
            .as_ref()
            .is_some_and(|model| model.text(id).trim().is_empty());
        if blank {
            edit(&ui, &shared, |model| model.commit(id));
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_commit_all(move || {
        let Some(ui) = weak.upgrade() else { return };
        let blank = shared
            .borrow()
            .prefs
            .model
            .as_ref()
            .is_some_and(OptionsModel::has_blank_text);
        if blank {
            edit(&ui, &shared, OptionsModel::commit_all);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_set_check(move |id, value| {
        let (Some(ui), Some(id)) = (weak.upgrade(), Id::from_name(&id)) else {
            return;
        };
        edit(&ui, &shared, |model| model.set_check(id, value));
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_set_choice(move |id, item| {
        let (Some(ui), Some(id), Ok(item)) =
            (weak.upgrade(), Id::from_name(&id), usize::try_from(item))
        else {
            return;
        };
        edit(&ui, &shared, |model| model.set_choice(id, item));
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_apply(move || {
        if let Some(ui) = weak.upgrade() {
            apply(&ui, &shared);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_discard(move || {
        if let Some(ui) = weak.upgrade() {
            edit(&ui, &shared, OptionsModel::discard_all);
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_reset_page(move |tab| {
        let (Some(ui), Some(page)) = (weak.upgrade(), Page::from_index(tab)) else {
            return;
        };
        edit(&ui, &shared, |model| {
            model.stage_defaults(Scope::Page(page))
        });
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_reset_all(move || {
        if let Some(ui) = weak.upgrade() {
            edit(&ui, &shared, |model| model.stage_defaults(Scope::All));
        }
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    prefs.on_undo_reset(move || {
        if let Some(ui) = weak.upgrade() {
            edit(&ui, &shared, OptionsModel::undo_defaults);
        }
    });
    let shared = state.clone();
    prefs.on_open_replays(move || open_replays(&shared));
}

#[cfg(test)]
mod tests {
    use super::*;
    use generals_online_prototype::{detect::Game, paths::AppPaths};

    /// Each installed client gets its own file; with none found, both are written.
    #[test]
    fn apply_writes_the_files_of_the_installed_clients() {
        assert_eq!(client_files(true, true), (true, true));
        assert_eq!(client_files(true, false), (true, false));
        assert_eq!(client_files(false, true), (false, true));
        assert_eq!(client_files(false, false), (true, true));
    }

    /// Apply reads and writes the selected game's Options.ini and also writes the other game's,
    /// never the same file twice; a game without its Documents folder is left out.
    #[test]
    fn apply_writes_the_options_ini_of_the_other_game() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let zero_hour = paths.for_game(Game::ZeroHour).options_ini();
        let generals = paths.for_game(Game::Generals).options_ini();
        assert_ne!(zero_hour, generals);
        std::fs::create_dir_all(zero_hour.parent().unwrap()).unwrap();
        assert_eq!(
            other_options_inis(&paths, Game::ZeroHour),
            Vec::<std::path::PathBuf>::new()
        );
        assert_eq!(
            other_options_inis(&paths, Game::Generals),
            std::slice::from_ref(&zero_hour)
        );
        std::fs::create_dir_all(generals.parent().unwrap()).unwrap();
        assert_eq!(other_options_inis(&paths, Game::ZeroHour), [generals]);
        assert_eq!(other_options_inis(&paths, Game::Generals), [zero_hour]);
    }
}
