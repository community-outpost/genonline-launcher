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
