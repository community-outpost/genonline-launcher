// No console window for release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use generals_online_prototype::{
    Language, Session, Stage,
    app_state::{self, GameMonitor, Home, LauncherState, SetupChoice},
    config::UpdaterSettings,
    detect::{self, Candidate as DetectedFolder, SystemSources},
    log,
    paths::AppPaths,
    process::{SystemProcessTable, SystemSpawner},
    text,
    version::{self, PatchStatus},
};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::{cell::RefCell, ffi::OsString, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

slint::include_modules!();

/// At most this many detected folders are offered as cards.
const MAX_CANDIDATE_CARDS: usize = 2;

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
    detected: Vec<DetectedFolder>,
    review: Option<(Option<String>, PatchStatus)>,
    launcher: Option<LauncherState>,
    monitor: Arc<GameMonitor>,
    timer: Option<Timer>,
}

type State = Rc<RefCell<Shared>>;

fn set_text(value: impl Into<String>) -> SharedString {
    SharedString::from(value.into())
}

fn refresh(ui: &App, shared: &Shared) {
    let session = &shared.session;
    ui.set_stage(match session.stage {
        Stage::Welcome => 0,
        Stage::Game => 1,
        Stage::Review => 2,
        Stage::Launcher => 3,
    });
    ui.set_language(i32::from(session.language == Language::German));
    ui.set_game_path(set_text(session.game_directory.clone()));
    ui.set_acknowledged(session.acknowledged);
    ui.set_storage_note(set_text(text::storage_note(
        shared.paths.override_root(),
        session.language,
    )));
    let cards: Vec<Candidate> = shared
        .detected
        .iter()
        .take(MAX_CANDIDATE_CARDS)
        .map(|c| Candidate {
            title: set_text(text::origin_title(c.origin, session.language)),
            path: set_text(c.path.to_string_lossy().into_owned()),
            tag: set_text(text::origin_tag(c.origin, session.language)),
        })
        .collect();
    ui.set_candidates(ModelRc::new(VecModel::from(cards)));
    if let Some((release, patch)) = &shared.review {
        apply_pills(ui, release.as_deref(), patch, session.language);
    }
}

fn apply_pills(ui: &App, release: Option<&str>, patch: &PatchStatus, language: Language) {
    let (exe, exe_tone) = text::exe_pill(release, language);
    ui.set_exe_text(set_text(exe));
    ui.set_exe_tone(exe_tone.into());
    let (patch_text, patch_tone) = text::patch_pill(patch, language);
    ui.set_patch_text(set_text(patch_text));
    ui.set_patch_tone(patch_tone.into());
}

fn apply_home(ui: &App, home: &Home, language: Language) {
    apply_pills(ui, home.release.as_deref(), &home.patch, language);
    ui.set_version_text(set_text(text::version_label(home.release.as_deref())));
    ui.set_patch_fact(set_text(text::patch_fact(&home.patch, language)));
    ui.set_anticheat_text(set_text(text::anticheat_fact(
        &home.anticheat_provider,
        home.anticheat_available,
        language,
    )));
    ui.set_anticheat_ready(home.anticheat_available);
}

fn apply_running(ui: &App, running: bool, language: Language) {
    ui.set_game_running(running);
    ui.set_can_play(!running);
    ui.set_status_title(set_text(if running {
        text::running_title(language)
    } else {
        ""
    }));
    ui.set_play_text(set_text(if running {
        text::running_label(language)
    } else {
        text::play_label(language)
    }));
}

/// Reads the executable and patch file on a worker thread, then updates the home facts.
fn spawn_home_refresh(ui: &App, shared: &Shared) {
    let Some(launcher) = &shared.launcher else {
        return;
    };
    let paths = shared.paths.clone();
    let updater = shared.updater.clone();
    let game_dir = launcher.game_dir.clone();
    let language = shared.session.language;
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let home = app_state::gather_home(&paths, &updater, &game_dir);
        let _ = weak.upgrade_in_event_loop(move |ui| apply_home(&ui, &home, language));
    });
}

/// Switches to the launcher home: loads launcher.json, shows the real facts and starts the 1 s
/// game-process timer.
fn enter_launcher(ui: &App, state: &State) {
    {
        let mut s = state.borrow_mut();
        let game_dir = PathBuf::from(&s.session.game_directory);
        let launcher = LauncherState::load(&s.paths, game_dir.clone(), &s.game_args);
        ui.set_channel(i32::from(launcher.use_test_client()));
        ui.set_has_test_client(launcher.has_test_client());
        s.launcher = Some(launcher);
        let language = s.session.language;
        apply_running(ui, false, language);
        // Remember the folder like the C# launcher does on its first load.
        let required = s.updater.installation_discovery.validation_file.clone();
        if let Err(error) =
            detect::persist_if_valid(s.paths.install_store().as_ref(), &game_dir, &required)
        {
            log::error("Startup", "Could not remember the game folder", &error);
        }
        ui.set_version_text(set_text(text::version_label(None)));
        ui.set_patch_fact(SharedString::default());
        ui.set_anticheat_text(SharedString::default());
        spawn_home_refresh(ui, &s);
    }
    let weak = ui.as_weak();
    let shared = state.clone();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let monitor = shared.borrow().monitor.clone();
        let running = monitor.poll();
        if running != ui.get_game_running() {
            let s = shared.borrow();
            apply_running(&ui, running, s.session.language);
            if !running {
                // After the game exits: refresh version and patch facts.
                spawn_home_refresh(&ui, &s);
            }
        }
    });
    state.borrow_mut().timer = Some(timer);
}

fn enter_game_stage(shared: &mut Shared) {
    let store = shared.paths.install_store();
    let sources = SystemSources {
        store: store.as_ref(),
    };
    let info = &shared.updater.installation_discovery;
    shared.detected =
        detect::find_candidates(&sources, &info.validation_file, &info.steam_game_directory);
    if shared.session.game_directory.trim().is_empty()
        && let Some(first) = shared.detected.first()
    {
        shared.session.game_directory = first.path.to_string_lossy().into_owned();
    }
}

fn enter_review_stage(shared: &mut Shared) {
    let facts = version::gather_facts(
        std::path::Path::new(&shared.session.game_directory),
        shared.paths.documents_data(),
        &shared.updater,
        &shared.paths.community_patch_cache(),
    );
    shared.review = Some((facts.release, facts.patch));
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

fn main() {
    if let Err(message) = run() {
        report_startup_error(&message);
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let cli = parse_cli(std::env::args_os().skip(1).collect())?;
    let paths = match &cli.data_dir {
        Some(dir) => AppPaths::with_data_dir(dir),
        None => AppPaths::system(),
    };
    log::init(&paths.logs_dir());
    std::panic::set_hook(Box::new(|info| {
        log::global().write(log::Level::Error, "Panic", &info.to_string(), None);
    }));
    let updater = UpdaterSettings::load_validated().map_err(|e| e.to_string())?;
    let session = app_state::initial_session(&paths, &updater);
    log::info("Startup", &format!("Starting in {:?}", session.stage));

    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()
        .map_err(|e| e.to_string())?;
    let ui = App::new().map_err(|e| e.to_string())?;
    ui.set_play_text(set_text(text::play_label(session.language)));
    let start_in_launcher = session.stage == Stage::Launcher;
    let state: State = Rc::new(RefCell::new(Shared {
        paths,
        updater,
        session,
        game_args: cli.game_args,
        detected: Vec::new(),
        review: None,
        launcher: None,
        monitor: Arc::new(GameMonitor::new(Arc::new(SystemProcessTable))),
        timer: None,
    }));
    refresh(&ui, &state.borrow());
    if start_in_launcher {
        enter_launcher(&ui, &state);
    }
    wire_setup(&ui, &state);
    wire_launcher(&ui, &state);
    ui.run().map_err(|e| e.to_string())
}

fn wire_setup(ui: &App, state: &State) {
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_advance(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.session.set_game_directory(&ui.get_game_path());
        let language = s.session.language;
        match s.session.advance() {
            Ok(()) => {
                ui.set_error_message(SharedString::default());
                match s.session.stage {
                    Stage::Game => enter_game_stage(&mut s),
                    Stage::Review => enter_review_stage(&mut s),
                    _ => {}
                }
            }
            Err(e) => ui.set_error_message(set_text(text::validation_text(e, language))),
        }
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_go_back(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.session.set_game_directory(&ui.get_game_path());
        s.session.back();
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_language_changed(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        s.session.set_game_directory(&ui.get_game_path());
        s.session.acknowledged = ui.get_acknowledged();
        s.session.language = if index == 1 {
            Language::German
        } else {
            Language::English
        };
        ui.set_play_text(set_text(text::play_label(s.session.language)));
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_browse(move || {
        let Some(ui) = weak.upgrade() else { return };
        let language = shared.borrow().session.language;
        let mut dialog = rfd::FileDialog::new().set_title(if language == Language::German {
            "Command & Conquer: Generals – Zero Hour suchen"
        } else {
            "Locate Command & Conquer: Generals – Zero Hour"
        });
        let current = PathBuf::from(ui.get_game_path().as_str());
        if current.is_dir() {
            dialog = dialog.set_directory(current);
        }
        let Some(picked) = dialog.pick_folder() else {
            return;
        };
        let mut s = shared.borrow_mut();
        s.session.set_game_directory(&picked.to_string_lossy());
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_pick_candidate(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        let Some(path) = usize::try_from(index)
            .ok()
            .and_then(|i| s.detected.get(i))
            .map(|c| c.path.to_string_lossy().into_owned())
        else {
            return;
        };
        s.session.set_game_directory(&path);
        ui.set_error_message(SharedString::default());
        refresh(&ui, &s);
    });

    // "Finish setup" (the callback keeps its prototype name `create-profile`).
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_create_profile(move || {
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = shared.borrow_mut();
            s.session.acknowledged = ui.get_acknowledged();
            let language = s.session.language;
            let choice: SetupChoice = match s.session.choice() {
                Ok(choice) => choice,
                Err(e) => {
                    ui.set_error_message(set_text(text::validation_text(e, language)));
                    return;
                }
            };
            if let Err(error) = app_state::finish_setup(&s.paths, &s.updater, &choice) {
                log::error("Setup", "Could not save the setup", &error);
                ui.set_error_message(set_text(text::save_failed_text(&error, language)));
                return;
            }
            log::info("Setup", "Setup finished");
            s.session.complete();
            ui.set_error_message(SharedString::default());
        }
        enter_launcher(&ui, &shared);
        refresh(&ui, &shared.borrow());
    });
}

fn wire_launcher(ui: &App, state: &State) {
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_play(move || {
        let Some(ui) = weak.upgrade() else { return };
        let s = shared.borrow();
        let language = s.session.language;
        let Some(launcher) = &s.launcher else { return };
        if ui.get_game_running() {
            return;
        }
        let outcome = launcher
            .plan_play(&s.paths, &s.game_args, false)
            .and_then(|plan| s.monitor.launch(&plan, &SystemSpawner));
        match outcome {
            Ok(()) => {
                ui.set_launch_error(SharedString::default());
                apply_running(&ui, true, language);
            }
            Err(error) => {
                log::error("Game", "Game launch failed", &error);
                ui.set_launch_error(set_text(text::launch_error_text(&error, language)));
            }
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_channel_changed(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        let language = s.session.language;
        let paths = s.paths.clone();
        let Some(launcher) = s.launcher.as_mut() else {
            return;
        };
        match launcher.set_use_test_client(&paths, index == 1) {
            Ok(()) => ui.set_launch_error(SharedString::default()),
            Err(error) => {
                log::error("Settings", "Could not save the client channel", &error);
                // Show what is actually saved.
                ui.set_channel(i32::from(launcher.use_test_client()));
                let summary = if language == Language::German {
                    "Der Client-Kanal konnte nicht gespeichert werden"
                } else {
                    "Could not save the client channel"
                };
                ui.set_launch_error(set_text(format!("{summary}: {error}")));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn data_dir_is_extracted_and_everything_else_is_forwarded() {
        let cli = parse_cli(args(&["-win", "--data-dir", "C:\\scratch", "-xres", "800"])).unwrap();
        assert_eq!(cli.data_dir, Some(PathBuf::from("C:\\scratch")));
        assert_eq!(cli.game_args, args(&["-win", "-xres", "800"]));
        assert!(parse_cli(args(&[])).unwrap().data_dir.is_none());
    }

    #[test]
    fn data_dir_must_be_absolute_and_present() {
        assert!(parse_cli(args(&["--data-dir", "relative"])).is_err());
        assert!(parse_cli(args(&["--data-dir"])).is_err());
    }
}
