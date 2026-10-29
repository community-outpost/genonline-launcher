//! Drives the window chrome of the launcher home in the compiled UI (headless software renderer):
//! the 32 px title bar with its caption buttons and icon buttons, the tab bar that exists only with
//! more than one page, and the status chip that opens Troubleshooting.

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{
    ComponentHandle, LogicalPosition,
    platform::{PointerEventButton, WindowEvent},
};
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

fn click(app: &App, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let window = app.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

/// The launcher home at the design size.
fn home() -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(960., 600.));
    app.set_stage(3);
    app.set_launcher_view(0);
    app.set_anticheat_text("Anti-cheat".into());
    app.set_anticheat_ready(true);
    app.set_patch_fact("Patch 1.0.1".into());
    app.set_has_stats(true);
    slint::platform::update_timers_and_animations();
    app
}

fn elements(app: &App, role: AccessibleRole, label: &str) -> Vec<ElementHandle> {
    let wanted = label.to_owned();
    ElementQuery::from_root(app)
        .match_accessible_role(role)
        .match_predicate(move |e| e.accessible_label().is_some_and(|l| l == wanted))
        .find_all()
}

fn element(app: &App, role: AccessibleRole, label: &str) -> ElementHandle {
    elements(app, role, label)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("no {role:?} labelled {label:?}"))
}

fn centre(element: &ElementHandle) -> (f32, f32) {
    let (at, size) = (element.absolute_position(), element.size());
    (at.x + size.width / 2., at.y + size.height / 2.)
}

#[test]
fn caption_buttons_are_windows_11_sized_and_flush_with_the_corner() {
    let app = home();
    let close = element(&app, AccessibleRole::Button, "Close");
    let minimise = element(&app, AccessibleRole::Button, "Minimise");
    for (button, x) in [(&minimise, 868.), (&close, 914.)] {
        let (at, size) = (button.absolute_position(), button.size());
        assert_eq!((at.x, at.y), (x, 0.), "flush with the top of the window");
        assert_eq!((size.width, size.height), (46., 32.));
    }

    // Right-to-left keeps the controls in the top-right corner.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let close = element(&app, AccessibleRole::Button, "Close");
    assert_eq!(close.absolute_position().x, 914.);
}

#[test]
fn title_bar_buttons_click_and_the_rest_drags() {
    let app = home();
    let (dragged, helped, closed) = (
        Rc::new(Cell::new(0)),
        Rc::new(Cell::new(0)),
        Rc::new(Cell::new(0)),
    );
    let counter = dragged.clone();
    app.global::<Chrome>().on_drag(move || counter.set(counter.get() + 1));
    let counter = closed.clone();
    app.global::<Chrome>().on_close(move || counter.set(counter.get() + 1));
    let counter = helped.clone();
    app.on_open_discord(move || counter.set(counter.get() + 1));

    let discord = element(&app, AccessibleRole::Button, "Discord");
    assert_eq!(
        discord.accessible_description().as_deref(),
        Some("Join the community on Discord")
    );
    assert!(
        elements(&app, AccessibleRole::Button, "Help").is_empty(),
        "the Help button became the Discord button"
    );
    let (x, y) = centre(&discord);
    assert!(y < 32., "the icons sit in the 32 px title bar");
    click(&app, x, y);
    assert_eq!((helped.get(), dragged.get()), (1, 0), "an icon is not a drag handle");

    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Close"));
    click(&app, x, y);
    assert_eq!((closed.get(), dragged.get()), (1, 0));

    // Empty title bar: a left press starts a drag.
    click(&app, 300., 16.);
    assert_eq!(dragged.get(), 1);

    // Options is one of the icons: it opens the Options view.
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Options"));
    click(&app, x, y);
    assert_eq!(app.get_launcher_view(), 1);
}

#[test]
fn the_tab_bar_exists_only_with_more_than_one_page() {
    let app = home();
    assert!(
        elements(&app, AccessibleRole::Tab, "Play").is_empty(),
        "patch notes are off: one page, no tab bar"
    );

    app.set_patch_notes_enabled(true);
    app.set_patch_notes_available(true);
    slint::platform::update_timers_and_animations();
    let play = element(&app, AccessibleRole::Tab, "Play");
    let notes = element(&app, AccessibleRole::Tab, "Patch notes");
    let (play_at, notes_at) = (play.absolute_position(), notes.absolute_position());
    assert_eq!(play_at.x, 28., "start-aligned on the gutter");
    assert!(notes_at.x > play_at.x + play.size().width);
    assert!(play_at.y >= 32., "below the title bar");

    // Mirrored: the tabs start at the right gutter.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let play = element(&app, AccessibleRole::Tab, "Play");
    assert_eq!(play.absolute_position().x + play.size().width, 960. - 28.);
    app.global::<Locale>().set_rtl(false);

    // Switching the feature off again removes the bar and the hero takes the space back.
    app.set_patch_notes_enabled(false);
    slint::platform::update_timers_and_animations();
    assert!(elements(&app, AccessibleRole::Tab, "Play").is_empty());
}

#[test]
fn the_status_chip_lists_the_issues_and_opens_troubleshooting() {
    let app = home();
    let healthy = element(&app, AccessibleRole::Button, "Anti-cheat \u{b7} Patch 1.0.1");
    assert_eq!(
        healthy.accessible_description().as_deref(),
        Some("Opens Troubleshooting")
    );

    app.set_anticheat_text("Easy Anti-Cheat not installed".into());
    app.set_anticheat_ready(false);
    app.set_patch_fact("Patch missing \u{b7} repair recommended".into());
    app.set_patch_fact_warn(true);
    slint::platform::update_timers_and_animations();
    let chip = element(
        &app,
        AccessibleRole::Button,
        "Easy Anti-Cheat not installed \u{b7} Patch missing \u{b7} repair recommended",
    );
    // Bottom end corner of the hero: above the play bar, on the end gutter.
    let (at, size) = (chip.absolute_position(), chip.size());
    assert_eq!(at.x + size.width, 960. - 28.);
    assert!(at.y + size.height <= 600. - 96.);

    let (x, y) = centre(&chip);
    click(&app, x, y);
    assert_eq!((app.get_launcher_view(), app.get_options_tab()), (1, 5));
}

#[test]
fn the_test_data_folder_sits_in_the_start_corner_clear_of_the_chip() {
    let app = home();
    app.set_storage_note("Test data folder: C:\\Temp\\x".into());
    slint::platform::update_timers_and_animations();
    let chip = element(&app, AccessibleRole::Button, "Anti-cheat \u{b7} Patch 1.0.1");
    let note = ElementQuery::from_root(&app)
        .match_predicate(|e| {
            e.accessible_label()
                .is_some_and(|l| l.starts_with("Test data folder"))
        })
        .find_all();
    let note = note.first().expect("the sandbox note is shown");
    let (note_at, note_size) = (note.absolute_position(), note.size());
    assert_eq!(note_at.x, 28., "start gutter");
    assert!(note_at.x + note_size.width < chip.absolute_position().x);
}
