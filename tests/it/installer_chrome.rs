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
        found(ZERO_HOUR_PATH, "Steam", "steam"),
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

/// Generals switched off (`app_state::GENERALS_ENABLED`): only Zero Hour is offered, even when
/// a Generals row is in the model, and a found Generals never counts.
#[test]
fn without_generals_only_zero_hour_is_offered() {
    let (app, _) = games(both_found());
    app.set_generals_offered(false);
    assert!(labelled(&app, AccessibleRole::Groupbox, "Generals").is_empty());
    one(&app, AccessibleRole::Groupbox, "Zero Hour");
    assert!(!has_text(&app, "GENERALS"));
    assert!(!has_text(&app, GENERALS_PATH));
    assert!(has_text(&app, "Zero Hour will be set up."));
    assert!(next_enabled(&app));

    let (app, _) = games(vec![found(GENERALS_PATH, "Retail disc", "disc"), missing()]);
    app.set_generals_offered(false);
    assert!(has_text(&app, "Pick at least one game folder to continue."));
    assert!(!next_enabled(&app));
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
    let (app, calls) = games(vec![missing(), found(ZERO_HOUR_PATH, "Steam", "steam")]);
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

/// The dialogs a cog opened for `game`: a group named for the game, described as its settings.
fn dialogs(app: &App, game: &str) -> Vec<ElementHandle> {
    labelled(app, AccessibleRole::Groupbox, game)
        .into_iter()
        .filter(|e| e.accessible_description().as_deref() == Some("Game settings"))
        .collect()
}

fn dialog(app: &App, game: &str) -> ElementHandle {
    let found = dialogs(app, game);
    assert_eq!(found.len(), 1, "one settings dialog for {game}");
    found.into_iter().next().unwrap()
}

fn key(app: &App, key: slint::platform::Key) {
    let text: slint::SharedString = key.into();
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
    slint::platform::update_timers_and_animations();
}

fn click(app: &App, x: f32, y: f32) {
    let position = slint::LogicalPosition::new(x, y);
    let button = slint::platform::PointerEventButton::Left;
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
    slint::platform::update_timers_and_animations();
}

#[test]
fn the_cog_opens_a_centred_dialog_for_its_game() {
    let (app, _) = games(both_found());
    assert!(dialogs(&app, "Zero Hour").is_empty());
    assert!(labelled(&app, AccessibleRole::Button, "Done").is_empty());
    row_button(&app, "Game settings", "Zero Hour").invoke_accessible_default_action();
    assert_eq!(app.get_game_menu(), 1);
    let dialog = dialog(&app, "Zero Hour");
    assert!(dialogs(&app, "Generals").is_empty());
    // The game's name as the title, its switch, its folder in full and the two buttons.
    assert!(has_text(&app, "Zero Hour"));
    assert_eq!(
        one(&app, AccessibleRole::Switch, "Set up this game").accessible_checked(),
        Some(true)
    );
    assert_eq!(
        labelled(&app, AccessibleRole::Text, ZERO_HOUR_PATH).len(),
        2
    );
    one(&app, AccessibleRole::Button, "Change folder…");
    one(&app, AccessibleRole::Button, "Done");
    // Centred over the setup window, in both reading directions.
    let centre = |d: &ElementHandle| {
        let (p, s) = (d.absolute_position(), d.size());
        (p.x + s.width / 2., p.y + s.height / 2.)
    };
    let (x, y) = centre(&dialog);
    assert!((x - 480.).abs() <= 1. && (y - 300.).abs() <= 1., "{x},{y}");
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let (x, y) = centre(&self::dialog(&app, "Zero Hour"));
    assert!((x - 480.).abs() <= 1. && (y - 300.).abs() <= 1., "{x},{y}");
}

#[test]
fn the_dialog_switch_and_change_folder_report_their_row() {
    let (app, calls) = games(both_found());
    row_button(&app, "Game settings", "Zero Hour").invoke_accessible_default_action();
    one(&app, AccessibleRole::Switch, "Set up this game").invoke_accessible_default_action();
    // Row 1 (Zero Hour) was switched off; the dialog stays open on it.
    use slint::Model;
    assert!(!app.get_games().row_data(1).unwrap().enabled);
    assert!(app.get_games().row_data(0).unwrap().enabled);
    assert_eq!(
        one(&app, AccessibleRole::Switch, "Set up this game").accessible_checked(),
        Some(false)
    );
    dialog(&app, "Zero Hour");
    assert!(has_text(&app, "Generals will be set up."));
    // Change folder asks for row 1's folder and closes the dialog.
    one(&app, AccessibleRole::Button, "Change folder…").invoke_accessible_default_action();
    assert_eq!(calls.borrow().browsed, [1]);
    assert!(dialogs(&app, "Zero Hour").is_empty());
    assert_eq!(app.get_game_menu(), -1);
}

#[test]
fn done_escape_and_the_backdrop_close_the_dialog() {
    let (app, _) = games(both_found());
    row_button(&app, "Game settings", "Generals").invoke_accessible_default_action();
    dialog(&app, "Generals");
    one(&app, AccessibleRole::Button, "Done").invoke_accessible_default_action();
    assert!(dialogs(&app, "Generals").is_empty());
    assert_eq!(app.get_game_menu(), -1);

    row_button(&app, "Game settings", "Generals").invoke_accessible_default_action();
    dialog(&app, "Generals");
    key(&app, slint::platform::Key::Escape);
    assert!(dialogs(&app, "Generals").is_empty());
    assert_eq!(app.get_game_menu(), -1);

    row_button(&app, "Game settings", "Generals").invoke_accessible_default_action();
    dialog(&app, "Generals");
    // A click on the panel keeps it open; one on the dimmed backdrop closes it.
    click(&app, 480., 300.);
    dialog(&app, "Generals");
    click(&app, 20., 580.);
    assert!(dialogs(&app, "Generals").is_empty());
    assert_eq!(app.get_game_menu(), -1);
}

#[test]
fn tab_stays_inside_the_dialog_and_space_works_its_controls() {
    let (app, _) = games(both_found());
    row_button(&app, "Game settings", "Zero Hour").invoke_accessible_default_action();
    use slint::Model;
    // Tab: the switch first; Space toggles it.
    key(&app, slint::platform::Key::Tab);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: " ".into() });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: " ".into() });
    assert!(!app.get_games().row_data(1).unwrap().enabled);
    // Change folder…, Done, then back to the switch: the focus never leaves the dialog.
    for _ in 0..3 {
        key(&app, slint::platform::Key::Tab);
    }
    key(&app, slint::platform::Key::Return);
    assert!(app.get_games().row_data(1).unwrap().enabled);
    // Shift+Tab from the switch wraps to Done; Enter closes the dialog.
    key(&app, slint::platform::Key::Backtab);
    key(&app, slint::platform::Key::Return);
    assert!(dialogs(&app, "Zero Hour").is_empty());
}

#[test]
fn the_cog_dialog_switches_a_game_off_and_the_summary_follows() {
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

// --- Anti-cheat step --------------------------------------------------------------------------

const EAC: &str = "Easy Anti-Cheat";
const GO_AC: &str = "Generals Online Anti-Cheat";
const ACCEPT: &str = "I accept the Easy Anti-Cheat terms";

/// The anti-cheat step (stage 2) at the design size.
fn anticheat() -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(960., 600.));
    app.set_stage(2);
    slint::platform::update_timers_and_animations();
    app
}

fn checked(app: &App, role: AccessibleRole, label: &str) -> Option<bool> {
    one(app, role, label).accessible_checked()
}

#[test]
fn the_anticheat_step_offers_two_cards_easy_anticheat_first_and_checked() {
    let app = anticheat();
    assert!(has_text(&app, "CHOOSE YOUR ANTI-CHEAT"));
    assert!(has_text(
        &app,
        "Online games need one. You can change it later in Options."
    ));
    let eac = one(&app, AccessibleRole::RadioButton, EAC);
    let go = one(&app, AccessibleRole::RadioButton, GO_AC);
    assert!(eac.absolute_position().x < go.absolute_position().x);
    assert_eq!(eac.accessible_checked(), Some(true));
    assert_eq!(go.accessible_checked(), Some(false));
    for text in [
        "Recommended",
        "Epic's anti-cheat service. Installs a small Windows service.",
        "Proprietary license · needs administrator",
        "Built into the game client. Nothing extra to install.",
        "Open source · GPL v3",
    ] {
        assert!(has_text(&app, text), "{text}");
    }
}

#[test]
fn the_anticheat_cards_follow_the_reading_direction() {
    let app = anticheat();
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let eac = one(&app, AccessibleRole::RadioButton, EAC);
    let go = one(&app, AccessibleRole::RadioButton, GO_AC);
    assert!(eac.absolute_position().x > go.absolute_position().x);
}

#[test]
fn easy_anticheat_needs_its_terms_accepted_before_next() {
    let app = anticheat();
    assert!(has_text(&app, "Easy Anti-Cheat terms"));
    assert!(has_text(
        &app,
        "Easy Anti-Cheat is provided by Epic Games under its own terms."
    ));
    assert_eq!(checked(&app, AccessibleRole::Checkbox, ACCEPT), Some(false));
    assert!(!next_enabled(&app));
    one(&app, AccessibleRole::Checkbox, ACCEPT).invoke_accessible_default_action();
    assert_eq!(checked(&app, AccessibleRole::Checkbox, ACCEPT), Some(true));
    assert!(app.get_eac_terms_accepted());
    assert!(next_enabled(&app));
    let advanced = Rc::new(Cell::new(false));
    let a = advanced.clone();
    app.on_advance(move || a.set(true));
    one(&app, AccessibleRole::Button, "Next").invoke_accessible_default_action();
    assert!(advanced.get());
}

#[test]
fn show_terms_reveals_the_terms_and_hide_terms_folds_them() {
    let app = anticheat();
    let terms = |app: &App| {
        ElementHandle::find_by_accessible_label(app, "Easy Anti-Cheat terms text").count()
    };
    assert_eq!(terms(&app), 0);
    one(&app, AccessibleRole::Button, "Show terms").invoke_accessible_default_action();
    assert_eq!(terms(&app), 1);
    one(&app, AccessibleRole::Button, "Hide terms").invoke_accessible_default_action();
    assert_eq!(terms(&app), 0);
    one(&app, AccessibleRole::Button, "Show terms");
}

#[test]
fn generals_online_anticheat_needs_no_terms() {
    let app = anticheat();
    one(&app, AccessibleRole::RadioButton, GO_AC).invoke_accessible_default_action();
    assert_eq!(
        checked(&app, AccessibleRole::RadioButton, GO_AC),
        Some(true)
    );
    assert_eq!(checked(&app, AccessibleRole::RadioButton, EAC), Some(false));
    assert_eq!(app.get_setup_anticheat(), 1);
    assert!(has_text(
        &app,
        "Generals Online Anti-Cheat needs no extra terms."
    ));
    assert!(labelled(&app, AccessibleRole::Checkbox, ACCEPT).is_empty());
    assert!(next_enabled(&app));
}

const EOS_P2P: &str = "EOS P2P";
const EOS_P2P_HINT: &str =
    "Connects you through Epic's relay when a direct connection to another player fails.";
const EOS_P2P_LOCKED: &str = "Always on with Easy Anti-Cheat.";

#[test]
fn the_anticheat_step_offers_the_eos_p2p_switch() {
    let app = anticheat();
    one(&app, AccessibleRole::Switch, EOS_P2P);
    one(&app, AccessibleRole::RadioButton, GO_AC).invoke_accessible_default_action();
    one(&app, AccessibleRole::Switch, EOS_P2P);
    assert!(has_text(&app, EOS_P2P_HINT));
}

#[test]
fn easy_anticheat_keeps_eos_p2p_on_and_locked() {
    let app = anticheat();
    app.set_setup_eos_p2p(false);
    slint::platform::update_timers_and_animations();
    let switch = one(&app, AccessibleRole::Switch, EOS_P2P);
    assert_eq!(switch.accessible_checked(), Some(true));
    assert_eq!(switch.accessible_enabled(), Some(false));
    assert!(has_text(&app, EOS_P2P_LOCKED));
    switch.invoke_accessible_default_action();
    assert!(!app.get_setup_eos_p2p());
    assert_eq!(checked(&app, AccessibleRole::Switch, EOS_P2P), Some(true));
}

#[test]
fn generals_online_anticheat_lets_eos_p2p_be_turned_off() {
    let app = anticheat();
    one(&app, AccessibleRole::RadioButton, GO_AC).invoke_accessible_default_action();
    // On by default.
    assert!(app.get_setup_eos_p2p());
    let switch = one(&app, AccessibleRole::Switch, EOS_P2P);
    assert_eq!(switch.accessible_checked(), Some(true));
    assert_eq!(switch.accessible_enabled(), Some(true));
    assert!(!has_text(&app, EOS_P2P_LOCKED));
    switch.invoke_accessible_default_action();
    assert!(!app.get_setup_eos_p2p());
    assert_eq!(checked(&app, AccessibleRole::Switch, EOS_P2P), Some(false));
    // Next still needs no terms.
    assert!(next_enabled(&app));
    one(&app, AccessibleRole::Switch, EOS_P2P).invoke_accessible_default_action();
    assert!(app.get_setup_eos_p2p());
}

// --- Ready step -------------------------------------------------------------------------------

const CRASH_TEXT: &str = "For the launcher and the game: sends where it crashed and its state at that moment, to help fix bugs. Your account name is not attached. Turn this off any time in Options.";

fn line(name: &str, note: &str, admin: bool, status: &str, done: bool) -> ReadyRow {
    ReadyRow {
        name: name.into(),
        note: note.into(),
        admin,
        status: status.into(),
        done,
        state: 0,
    }
}

/// Easy Anti-Cheat and both games, the Visual C++ runtime still to install.
fn eac_both() -> Vec<ReadyRow> {
    vec![
        line("Visual C++ runtime", "", true, "", false),
        line(EAC, "Installs a small Windows service.", true, "", false),
        line("Generals Online launcher", "", false, "", false),
        line(
            "Generals Online for Generals",
            GENERALS_PATH,
            false,
            "",
            false,
        ),
        line(
            "Generals Online for Zero Hour",
            ZERO_HOUR_PATH,
            false,
            "",
            false,
        ),
    ]
}

/// Generals Online Anti-Cheat and Zero Hour alone, the runtime already installed.
fn go_zero_hour() -> Vec<ReadyRow> {
    vec![
        line("Visual C++ runtime", "", false, "Already installed", true),
        line("Generals Online launcher", "", false, "", false),
        line(
            "Generals Online for Zero Hour",
            ZERO_HOUR_PATH,
            false,
            "",
            false,
        ),
    ]
}

/// The Ready step (stage 3) with the given games and lines, like the launcher sets it.
fn ready(games: Vec<GameRow>, steps: Vec<ReadyRow>) -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(960., 600.));
    app.set_stage(3);
    app.set_games(slint::ModelRc::new(slint::VecModel::from(games)));
    app.set_needs_admin(steps.iter().any(|s| s.admin && !s.done));
    app.set_ready_steps(slint::ModelRc::new(slint::VecModel::from(steps)));
    slint::platform::update_timers_and_animations();
    app
}

#[test]
fn ready_shows_the_summary_and_every_line_with_its_admin_badge() {
    let app = ready(both_found(), eac_both());
    assert!(has_text(&app, "READY TO INSTALL"));
    assert!(has_text(&app, "Nothing on your PC has changed yet."));
    assert!(has_text(&app, "Setup will set up Generals and Zero Hour."));
    for text in [
        "Visual C++ runtime",
        EAC,
        "Installs a small Windows service.",
        "Generals Online launcher",
        "Generals Online for Generals",
        "Generals Online for Zero Hour",
        GENERALS_PATH,
        ZERO_HOUR_PATH,
    ] {
        assert!(has_text(&app, text), "{text}");
    }
    // The runtime and Easy Anti-Cheat need administrator rights.
    assert_eq!(labelled(&app, AccessibleRole::Text, "Admin").len(), 2);
    // In install order, top to bottom.
    let y = |text: &str| {
        labelled(&app, AccessibleRole::Text, text)[0]
            .absolute_position()
            .y
    };
    assert!(y("Visual C++ runtime") < y(EAC));
    assert!(y(EAC) < y("Generals Online launcher"));
    assert!(y("Generals Online launcher") < y("Generals Online for Generals"));
    assert!(y("Generals Online for Generals") < y("Generals Online for Zero Hour"));
    // The list is always shown: no toggle.
    for toggle in ["Hide details", "Show details"] {
        assert!(labelled(&app, AccessibleRole::Button, toggle).is_empty());
        assert!(!has_text(&app, toggle));
    }
}

#[test]
fn ready_without_easy_anticheat_lists_no_eac_line_and_no_admin() {
    let app = ready(
        vec![missing(), found(ZERO_HOUR_PATH, "Steam", "steam")],
        go_zero_hour(),
    );
    assert!(has_text(&app, "Setup will set up Zero Hour."));
    assert!(!has_text(&app, EAC));
    assert!(!has_text(&app, "Generals Online for Generals"));
    assert!(has_text(&app, "Already installed"));
    assert!(labelled(&app, AccessibleRole::Text, "Admin").is_empty());
    assert!(!has_text(
        &app,
        "Windows asks for administrator permission once"
    ));
}

#[test]
fn ready_says_windows_asks_once_when_a_line_needs_admin() {
    let app = ready(both_found(), eac_both());
    assert!(has_text(
        &app,
        "Windows asks for administrator permission once"
    ));
}

#[test]
fn ready_has_the_shortcut_and_crash_report_switches_all_on() {
    let app = ready(both_found(), eac_both());
    for label in [
        "Desktop shortcut",
        "Start menu shortcut",
        "Send crash reports",
    ] {
        assert_eq!(
            checked(&app, AccessibleRole::Switch, label),
            Some(true),
            "{label}"
        );
    }
    assert!(has_text(&app, CRASH_TEXT));
    // Each switch keeps the player's choice.
    one(&app, AccessibleRole::Switch, "Send crash reports").invoke_accessible_default_action();
    assert!(!app.get_send_crash_reports());
    assert_eq!(
        checked(&app, AccessibleRole::Switch, "Send crash reports"),
        Some(false)
    );
    one(&app, AccessibleRole::Switch, "Desktop shortcut").invoke_accessible_default_action();
    assert!(!app.get_desktop_shortcut());
    one(&app, AccessibleRole::Switch, "Start menu shortcut").invoke_accessible_default_action();
    assert!(!app.get_start_menu_shortcut());
}

#[test]
fn ready_offers_no_shortcut_switches_when_not_a_fresh_install() {
    let app = ready(both_found(), eac_both());
    app.set_offer_shortcuts(false);
    slint::platform::update_timers_and_animations();
    assert!(labelled(&app, AccessibleRole::Switch, "Desktop shortcut").is_empty());
    assert!(labelled(&app, AccessibleRole::Switch, "Start menu shortcut").is_empty());
    one(&app, AccessibleRole::Switch, "Send crash reports");
}

#[test]
fn show_privacy_policy_reveals_it_and_hide_folds_it() {
    let app = ready(both_found(), eac_both());
    let policy =
        |app: &App| ElementHandle::find_by_accessible_label(app, "Privacy policy text").count();
    assert_eq!(policy(&app), 0);
    one(&app, AccessibleRole::Button, "Show privacy policy").invoke_accessible_default_action();
    assert_eq!(policy(&app), 1);
    assert!(app.get_privacy_open());
    one(&app, AccessibleRole::Button, "Hide privacy policy").invoke_accessible_default_action();
    assert_eq!(policy(&app), 0);
}

#[test]
fn install_finishes_setup_and_back_returns_to_the_anticheat_step() {
    let app = ready(both_found(), eac_both());
    let (finished, back) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
    let (f, b) = (finished.clone(), back.clone());
    app.on_create_profile(move || f.set(true));
    app.on_go_back(move || b.set(true));
    assert!(labelled(&app, AccessibleRole::Button, "Finish setup").is_empty());
    let install = one(&app, AccessibleRole::Button, "Install");
    assert_eq!(install.accessible_enabled(), Some(true));
    install.invoke_accessible_default_action();
    assert!(finished.get());
    one(&app, AccessibleRole::Button, "Back").invoke_accessible_default_action();
    assert!(back.get());
}
