//! S9: the Options actions the launcher refuses while a game runs are greyed out with a reason
//! line, and they are enabled again when the game exits.

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::ComponentHandle;

use genonline_launcher::ui::*;

const FOLDERS_NOTE: &str = "Close the game to change the folders.";
const REPAIRS_NOTE: &str = "Close the game to repair or install.";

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
    // Only what is on screen is found, and the Folders section sits below the community patch switch.
    app.window().set_size(slint::LogicalSize::new(1280., 1000.));
    app.set_stage(4);
    app.set_launcher_view(1);
    app.set_options_tab(tab);
    slint::platform::update_timers_and_animations();
    app
}

/// Sets the game state that the process poll applies when a game starts or exits.
fn set_running(app: &App, running: bool) {
    app.set_game_running(running);
    app.global::<Folders>().set_locked(running);
    app.set_options_enabled(!running);
    app.global::<Diagnostics>().set_repair_enabled(!running);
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
    let app = options(8);
    set_running(&app, true);
    assert_eq!(buttons_enabled(&app, "Change…"), [Some(false); 4]);
    assert!(has_text(&app, FOLDERS_NOTE));
    set_running(&app, false);
    assert_eq!(buttons_enabled(&app, "Change…"), [Some(true); 4]);
    assert!(!has_text(&app, FOLDERS_NOTE));
}

#[test]
fn the_repair_greys_out_with_a_reason_while_the_game_runs() {
    let app = options(5);
    set_running(&app, true);
    assert_eq!(buttons_enabled(&app, "Repair"), [Some(false)]);
    assert!(has_text(&app, REPAIRS_NOTE));
    set_running(&app, false);
    assert_eq!(buttons_enabled(&app, "Repair"), [Some(true)]);
    assert!(!has_text(&app, REPAIRS_NOTE));
}

/// Troubleshooting has one Repair for every client and both games, beside the report actions.
#[test]
fn the_troubleshooting_tab_offers_one_repair_and_the_support_actions() {
    let app = options(5);
    for heading in ["REPORT A PROBLEM", "REPAIR", "LIVE STATUS"] {
        assert!(has_text(&app, heading), "{heading}");
    }
    for gone in ["REPAIR THE GAME", "WINDOWS COMPONENTS"] {
        assert!(!has_text(&app, gone), "{gone}");
    }
    for label in ["Repair", "Generate support bundle", "Open install folder"] {
        assert_eq!(buttons_enabled(&app, label), [Some(true)], "{label}");
    }
    for label in [
        "Repair installation",
        "Repair map cache",
        "Anti-cheat: Install",
        "Visual C++: Install",
        "Open logs folder",
    ] {
        assert!(buttons_enabled(&app, label).is_empty(), "{label}");
    }
    let d = app.global::<Diagnostics>();
    d.set_bundle_busy(true);
    slint::platform::update_timers_and_animations();
    assert_eq!(buttons_enabled(&app, "Saving…"), [Some(false)]);
}
