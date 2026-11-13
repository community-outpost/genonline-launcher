//! Drives the first-run installer in the compiled UI (headless software renderer): the sidebar with
//! its step list and version, the Welcome step's language cards with the "Detected" chip, and the
//! footer buttons.

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::ComponentHandle;
use std::{cell::Cell, rc::Rc};

slint::include_modules!();

fn platform() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .ok();
}

/// The installer's Welcome step at the design size, with German detected.
fn welcome() -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(960., 600.));
    app.set_stage(0);
    app.set_detected_language(1);
    app.set_launcher_version("2026.11.0".into());
    slint::platform::update_timers_and_animations();
    app
}

fn labelled(app: &App, role: AccessibleRole, label: &str) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(role))
        .collect()
}

fn one(app: &App, role: AccessibleRole, label: &str) -> ElementHandle {
    let found = labelled(app, role, label);
    assert_eq!(found.len(), 1, "exactly one {role:?} labelled {label:?}");
    found.into_iter().next().unwrap()
}

#[test]
fn welcome_offers_the_four_languages_as_cards() {
    let app = welcome();
    for name in ["English", "Deutsch", "Русский", "العربية"] {
        one(&app, AccessibleRole::RadioButton, name);
    }
    // The current language (English, index 0) is the checked card.
    assert_eq!(
        one(&app, AccessibleRole::RadioButton, "English").accessible_checked(),
        Some(true)
    );
    assert_eq!(
        one(&app, AccessibleRole::RadioButton, "Deutsch").accessible_checked(),
        Some(false)
    );
}

#[test]
fn the_detected_language_carries_the_detected_chip() {
    let app = welcome();
    // German is detected: its card says so in its description, the others do not.
    assert_eq!(
        one(&app, AccessibleRole::RadioButton, "Deutsch")
            .accessible_description()
            .as_deref(),
        Some("Detected")
    );
    assert_eq!(
        one(&app, AccessibleRole::RadioButton, "English")
            .accessible_description()
            .as_deref(),
        Some("")
    );
}

#[test]
fn picking_a_language_card_reports_its_index() {
    let app = welcome();
    let picked = Rc::new(Cell::new(-1));
    let seen = picked.clone();
    app.on_language_changed(move |index| seen.set(index));
    one(&app, AccessibleRole::RadioButton, "Русский").invoke_accessible_default_action();
    assert_eq!(picked.get(), 2);
}

#[test]
fn the_sidebar_lists_the_four_steps_and_the_version() {
    let app = welcome();
    for step in ["Welcome", "Games", "Anti-cheat", "Install"] {
        assert_eq!(
            labelled(&app, AccessibleRole::Text, step).len(),
            1,
            "step {step}"
        );
    }
    assert_eq!(
        labelled(&app, AccessibleRole::Text, "Launcher 2026.11.0").len(),
        1
    );
}

#[test]
fn get_started_advances_and_cancel_closes() {
    let app = welcome();
    let advanced = Rc::new(Cell::new(false));
    let closed = Rc::new(Cell::new(false));
    let a = advanced.clone();
    let c = closed.clone();
    app.on_advance(move || a.set(true));
    app.global::<Chrome>().on_close(move || c.set(true));
    one(&app, AccessibleRole::Button, "Get started").invoke_accessible_default_action();
    assert!(advanced.get());
    one(&app, AccessibleRole::Button, "Cancel").invoke_accessible_default_action();
    assert!(closed.get());
}

// --- Games step -------------------------------------------------------------------------------

const ZERO_HOUR_PATH: &str =
    r"C:\Demo\Steam\steamapps\common\Command & Conquer Generals - Zero Hour";
const GENERALS_PATH: &str = r"C:\Demo\EA Games\Command and Conquer Generals";

fn found(path: &str, source: &str, icon: &str) -> GameRow {
    GameRow {
        found: true,
        path: path.into(),
        source: source.into(),
        source_icon: icon.into(),
        enabled: true,
        can_use_found: false,
    }
}

fn missing() -> GameRow {
    GameRow {
        found: false,
        path: "".into(),
        source: "".into(),
        source_icon: "".into(),
        enabled: true,
        can_use_found: false,
    }
}

/// What the launcher reported back through the Games step callbacks.
#[derive(Default)]
struct Calls {
    browsed: Vec<i32>,
    used_found: Vec<i32>,
}

/// The Games step with the given rows (Generals, Zero Hour). Like the launcher, a switch click
/// writes the new state into the row.
fn games(rows: Vec<GameRow>) -> (App, Rc<std::cell::RefCell<Calls>>) {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(960., 600.));
    app.set_stage(1);
    let model = Rc::new(slint::VecModel::from(rows));
    app.set_games(slint::ModelRc::from(model.clone()));
    let calls = Rc::new(std::cell::RefCell::new(Calls::default()));
    app.on_game_toggled(move |index, on| {
        use slint::Model;
        let mut row = model.row_data(index as usize).unwrap();
        row.enabled = on;
        model.set_row_data(index as usize, row);
    });
    let c = calls.clone();
    app.on_browse_game(move |index| c.borrow_mut().browsed.push(index));
    let c = calls.clone();
    app.on_use_found_game(move |index| c.borrow_mut().used_found.push(index));
    slint::platform::update_timers_and_animations();
    (app, calls)
}

fn both_found() -> Vec<GameRow> {
    vec![
        found(GENERALS_PATH, "Retail disc", "disc"),
        found(ZERO_HOUR_PATH, "Steam", "download"),
    ]
}

fn has_text(app: &App, text: &str) -> bool {
    !labelled(app, AccessibleRole::Text, text).is_empty()
}

/// The button of the row of `game` (its accessible description names the game).
fn row_button(app: &App, label: &str, game: &str) -> ElementHandle {
    let found: Vec<_> = labelled(app, AccessibleRole::Button, label)
        .into_iter()
        .filter(|e| e.accessible_description().as_deref() == Some(game))
        .collect();
    assert_eq!(found.len(), 1, "one {label:?} button for {game}");
    found.into_iter().next().unwrap()
}

fn next_enabled(app: &App) -> bool {
    one(app, AccessibleRole::Button, "Next").accessible_enabled() == Some(true)
}

#[test]
fn one_row_per_game_generals_first() {
    let (app, _) = games(both_found());
    let generals = one(&app, AccessibleRole::Groupbox, "Generals");
    let zero_hour = one(&app, AccessibleRole::Groupbox, "Zero Hour");
    assert!(generals.absolute_position().y < zero_hour.absolute_position().y);
    assert_eq!(
        labelled(&app, AccessibleRole::Text, "COMMAND & CONQUER").len(),
        2
    );
    assert!(has_text(&app, "GENERALS"));
    assert!(has_text(&app, "GENERALS – ZERO HOUR"));
    assert!(has_text(&app, "WE FOUND YOUR GAMES"));
    assert!(has_text(&app, "Both games will be set up."));
    assert!(next_enabled(&app));
}

#[test]
fn a_found_game_shows_its_source_and_full_path() {
    let (app, _) = games(both_found());
    for text in ["Steam", ZERO_HOUR_PATH, "Retail disc", GENERALS_PATH] {
        assert!(has_text(&app, text), "{text}");
    }
    // A found game has no Browse box.
    assert!(labelled(&app, AccessibleRole::Button, "Browse…").is_empty());
}

#[test]
fn a_missing_game_is_a_browse_box_for_that_game() {
    let (app, calls) = games(vec![missing(), found(ZERO_HOUR_PATH, "Steam", "download")]);
    assert!(has_text(&app, "Not found"));
    assert!(has_text(
        &app,
        "Pick the folder that contains generals.exe."
    ));
    // Only found games have a cog.
    assert_eq!(
        labelled(&app, AccessibleRole::Button, "Game settings").len(),
        1
    );
    row_button(&app, "Browse…", "Generals").invoke_accessible_default_action();
    assert_eq!(calls.borrow().browsed, [0]);
    assert!(has_text(&app, "Zero Hour will be set up."));
    assert!(next_enabled(&app));
}

#[test]
fn the_cog_menu_switches_a_game_off_and_the_summary_follows() {
    let (app, _) = games(both_found());
    row_button(&app, "Game settings", "Generals").invoke_accessible_default_action();
    let switch = one(&app, AccessibleRole::Switch, "Set up this game");
    assert_eq!(switch.accessible_checked(), Some(true));
    switch.invoke_accessible_default_action();
    assert_eq!(
        one(&app, AccessibleRole::Switch, "Set up this game").accessible_checked(),
        Some(false)
    );
    assert!(has_text(&app, "Zero Hour will be set up."));
    assert!(next_enabled(&app));
    // Zero Hour off too: at least one game must stay on.
    row_button(&app, "Game settings", "Zero Hour").invoke_accessible_default_action();
    one(&app, AccessibleRole::Switch, "Set up this game").invoke_accessible_default_action();
    assert!(has_text(&app, "Switch on at least one game to continue."));
    assert!(!next_enabled(&app));
    // Back on: Generals alone.
    row_button(&app, "Game settings", "Generals").invoke_accessible_default_action();
    one(&app, AccessibleRole::Switch, "Set up this game").invoke_accessible_default_action();
    assert!(has_text(&app, "Generals will be set up."));
    assert!(next_enabled(&app));
}

#[test]
fn change_folder_and_use_the_found_folder_report_their_row() {
    let mut rows = both_found();
    rows[1].source = "Picked by hand".into();
    rows[1].can_use_found = true;
    let (app, calls) = games(rows);
    // Generals' folder was found: no way back to offer.
    row_button(&app, "Game settings", "Generals").invoke_accessible_default_action();
    assert!(labelled(&app, AccessibleRole::Button, "Use the folder we found").is_empty());
    one(&app, AccessibleRole::Button, "Change folder…").invoke_accessible_default_action();
    assert_eq!(calls.borrow().browsed, [0]);
    // The menu closed; Zero Hour's was picked by hand.
    assert!(labelled(&app, AccessibleRole::Button, "Change folder…").is_empty());
    row_button(&app, "Game settings", "Zero Hour").invoke_accessible_default_action();
    one(&app, AccessibleRole::Button, "Use the folder we found").invoke_accessible_default_action();
    assert_eq!(calls.borrow().used_found, [1]);
}

#[test]
fn nothing_found_asks_for_the_folders() {
    let (app, _) = games(vec![missing(), missing()]);
    assert!(has_text(&app, "FIND YOUR GAMES"));
    assert!(has_text(&app, "Pick at least one game folder to continue."));
    assert_eq!(labelled(&app, AccessibleRole::Button, "Browse…").len(), 2);
    assert!(!next_enabled(&app));
}
