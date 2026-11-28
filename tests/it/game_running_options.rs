//! S9: the Options actions the launcher refuses while a game runs are greyed out with a reason
//! line while it runs and enabled again when it exits (compiled UI, headless software renderer).

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::ComponentHandle;

use generals_online_prototype::ui::*;

const FOLDERS_NOTE: &str = "Close the game to change the folders.";
const REPAIRS_NOTE: &str = "Close the game to repair or install.";
const MISSING_CLIENT_NOTE: &str = "No Generals Online client is installed for this game and channel yet, so there is nothing to repair.";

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

fn options(tab: i32) -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1280., 800.));
    app.set_stage(4);
    app.set_launcher_view(1);
    app.set_options_tab(tab);
    slint::platform::update_timers_and_animations();
    app
}

/// The game state the launcher sets when the process poll sees a game start or exit.
fn set_running(app: &App, running: bool) {
    app.set_game_running(running);
    app.global::<Folders>().set_locked(running);
    app.set_options_enabled(!running);
    app.global::<Diagnostics>().set_repair_enabled(!running);
    app.global::<Diagnostics>()
        .set_install_repair_enabled(!running);
    app.global::<Diagnostics>()
        .set_runtime_action_enabled(!running);
    slint::platform::update_timers_and_animations();
}

fn has_text(app: &App, text: &str) -> bool {
    ElementHandle::find_by_accessible_label(app, text)
        .any(|e| e.accessible_role() == Some(AccessibleRole::Text))
}

fn buttons_enabled(app: &App, label: &str) -> Vec<Option<bool>> {
    ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .map(|e| e.accessible_enabled())
        .collect()
}

#[test]
fn the_folder_changes_grey_out_with_a_reason_while_the_game_runs() {
    let app = options(4);
    set_running(&app, true);
    assert_eq!(buttons_enabled(&app, "Change…"), [Some(false); 3]);
    assert!(has_text(&app, FOLDERS_NOTE));
    set_running(&app, false);
    assert_eq!(buttons_enabled(&app, "Change…"), [Some(true); 3]);
    assert!(!has_text(&app, FOLDERS_NOTE));
}

#[test]
fn the_repairs_grey_out_with_a_reason_while_the_game_runs() {
    let app = options(5);
    app.set_eac_action_text("Install".into());
    // The anti-cheat state alone allows the action: the running game holds it off.
    app.set_eac_action_enabled(true);
    set_running(&app, true);
    for label in [
        "Anti-cheat: Install",
        "Repair map cache",
        "Repair installation",
    ] {
        assert_eq!(buttons_enabled(&app, label), [Some(false)], "{label}");
    }
    assert!(has_text(&app, REPAIRS_NOTE));
    set_running(&app, false);
    for label in [
        "Anti-cheat: Install",
        "Repair map cache",
        "Repair installation",
    ] {
        assert_eq!(buttons_enabled(&app, label), [Some(true)], "{label}");
    }
    assert!(!has_text(&app, REPAIRS_NOTE));
}

/// S22: the Troubleshooting actions sit under one heading per kind (shown in capitals), and a game without a client
/// on its channel greys out the repairs that act on the client with a reason line.
#[test]
fn the_troubleshooting_tab_groups_its_actions_and_greys_out_repairs_without_a_client() {
    let app = options(5);
    for heading in [
        "REPORT A PROBLEM",
        "REPAIR THE GAME",
        "WINDOWS COMPONENTS",
        "LIVE STATUS",
    ] {
        assert!(has_text(&app, heading), "{heading}");
    }
    assert!(!has_text(&app, "FIX A PROBLEM"));
    app.set_eac_action_text("Install".into());
    app.set_eac_action_enabled(false);
    let d = app.global::<Diagnostics>();
    d.set_install_repair_enabled(false);
    d.set_client_missing(true);
    d.set_runtime_action_text("Install".into());
    d.set_runtime_action_enabled(true);
    slint::platform::update_timers_and_animations();
    assert_eq!(buttons_enabled(&app, "Repair installation"), [Some(false)]);
    assert_eq!(buttons_enabled(&app, "Anti-cheat: Install"), [Some(false)]);
    assert_eq!(buttons_enabled(&app, "Repair map cache"), [Some(true)]);
    assert_eq!(buttons_enabled(&app, "Visual C++: Install"), [Some(true)]);
    assert!(has_text(&app, MISSING_CLIENT_NOTE));
    d.set_client_missing(false);
    slint::platform::update_timers_and_animations();
    assert!(!has_text(&app, MISSING_CLIENT_NOTE));
}
