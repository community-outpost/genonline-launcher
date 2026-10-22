use generals_online_prototype::{Language, Session, Stage, Validation, load_profile, save_profile};
use slint::ComponentHandle;
use std::{cell::RefCell, path::PathBuf, rc::Rc};
slint::include_modules!();

fn error_text(error: Validation, language: Language) -> &'static str {
    match (error, language) {
        (Validation::PathRequired, Language::English) => "Enter your game folder.",
        (Validation::PathRequired, Language::German) => "Gib deinen Spielordner ein.",
        (Validation::PathNotAbsolute, Language::English) => "Enter an absolute folder path.",
        (Validation::PathNotAbsolute, Language::German) => {
            "Gib einen vollständigen Ordnerpfad ein."
        }
        (Validation::MissingGameFiles, Language::English) => {
            "The folder must contain Generals.exe and W3DZH.big."
        }
        (Validation::MissingGameFiles, Language::German) => {
            "Der Ordner muss Generals.exe und W3DZH.big enthalten."
        }
        (Validation::AcknowledgementRequired, Language::English) => {
            "Acknowledge the prototype limitation before continuing."
        }
        (Validation::AcknowledgementRequired, Language::German) => {
            "Bestätige zuerst die Einschränkung des Prototyps."
        }
        (Validation::InvalidStage, Language::English) => {
            "This action is not available on this page."
        }
        (Validation::InvalidStage, Language::German) => {
            "Diese Aktion ist auf dieser Seite nicht verfügbar."
        }
    }
}

fn refresh(ui: &App, session: &Session, directory: Option<&PathBuf>) {
    ui.set_stage(match session.stage {
        Stage::Welcome => 0,
        Stage::Game => 1,
        Stage::Review => 2,
        Stage::Launcher => 3,
    });
    ui.set_language(if session.language == Language::German {
        1
    } else {
        0
    });
    ui.set_game_path(session.game_directory.clone().into());
    ui.set_acknowledged(session.acknowledged);
    let note = match (directory, session.language) {
        (Some(path), Language::English) => format!("Prototype profile only: {}", path.display()),
        (Some(path), Language::German) => format!("Nur Testprofil: {}", path.display()),
        (None, Language::English) => "Session preview — nothing is saved. Use --data-dir with an absolute scratch folder to test reopening.".into(),
        (None, Language::German) => "Sitzungsvorschau — nichts wird gespeichert. Nutze --data-dir mit einem vollständigen Testordnerpfad zum erneuten Öffnen.".into(),
    };
    ui.set_storage_note(note.into());
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let directory = match args.as_slice() {
        [] => None,
        [flag, path] if flag == "--data-dir" => {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err("--data-dir must be an absolute, dedicated scratch directory".into());
            }
            Some(path)
        }
        _ => {
            return Err(
                "Usage: generals-online-prototype [--data-dir ABSOLUTE_SCRATCH_DIRECTORY]".into(),
            );
        }
    };
    let session = match directory
        .as_ref()
        .map(|p| load_profile(p))
        .transpose()?
        .flatten()
    {
        Some(profile) => Session::from_profile(profile),
        None => Session::default(),
    };
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()?;
    let ui = App::new()?;
    refresh(&ui, &session, directory.as_ref());
    let state = Rc::new(RefCell::new(session));
    let directory = Rc::new(directory);
    let weak = ui.as_weak();
    let state1 = state.clone();
    let dir1 = directory.clone();
    ui.on_advance(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut s = state1.borrow_mut();
        s.game_directory = ui.get_game_path().to_string();
        match s.next() {
            Ok(()) => ui.set_error_message("".into()),
            Err(e) => ui.set_error_message(error_text(e, s.language).into()),
        }
        refresh(&ui, &s, dir1.as_ref().as_ref());
    });
    let weak = ui.as_weak();
    let state1 = state.clone();
    let dir1 = directory.clone();
    ui.on_go_back(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut s = state1.borrow_mut();
        s.game_directory = ui.get_game_path().to_string();
        s.back();
        ui.set_error_message("".into());
        refresh(&ui, &s, dir1.as_ref().as_ref());
    });
    let weak = ui.as_weak();
    let state1 = state.clone();
    let dir1 = directory.clone();
    ui.on_language_changed(move |index| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut s = state1.borrow_mut();
        s.game_directory = ui.get_game_path().to_string();
        s.acknowledged = ui.get_acknowledged();
        s.language = if index == 1 {
            Language::German
        } else {
            Language::English
        };
        ui.set_error_message("".into());
        refresh(&ui, &s, dir1.as_ref().as_ref());
    });
    let weak = ui.as_weak();
    ui.on_create_profile(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut s = state.borrow_mut();
        s.acknowledged = ui.get_acknowledged();
        let profile = match s.profile() {
            Ok(p) => p,
            Err(e) => {
                ui.set_error_message(error_text(e, s.language).into());
                return;
            }
        };
        if let Some(path) = directory.as_ref() {
            if let Err(error) = save_profile(path, &profile) {
                let summary = if s.language == Language::German {
                    "Testprofil konnte nicht gespeichert werden"
                } else {
                    "Could not save prototype profile"
                };
                ui.set_error_message(format!("{summary}: {error}").into());
                return;
            }
        }
        s.complete();
        ui.set_error_message("".into());
        refresh(&ui, &s, directory.as_ref().as_ref());
    });
    ui.run()?;
    Ok(())
}
