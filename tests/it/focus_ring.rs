//! A mouse click leaves no focus ring behind, because a leftover ring reads as a glow around the
//! button on the next screen. Switches and side navigation items take Tab focus and act on Space and Enter.

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{
    ComponentHandle, LogicalPosition,
    platform::{Key, PointerEventButton, WindowEvent},
};

use genonline_launcher::ui::*;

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

/// Shows Setup's Welcome step at the design size, which stays in place because the click handler is not wired.
fn welcome() -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(0);
    slint::platform::update_timers_and_animations();
    app
}

fn button(app: &App, label: &str) -> ElementHandle {
    let found: Vec<_> = ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .collect();
    assert_eq!(found.len(), 1, "one {label:?} button");
    found.into_iter().next().unwrap()
}

/// Reports whether the 2 px sand ring is drawn 3 px outside the button, by sampling the pixel 2 px left of its middle.
fn ring_drawn(app: &App, button: &ElementHandle) -> bool {
    ring_at(app, button, -2.)
}

/// Samples the pixel `dx` px right of the element's start edge, halfway down.
fn ring_at(app: &App, button: &ElementHandle, dx: f32) -> bool {
    slint::platform::update_timers_and_animations();
    let shot = app.window().take_snapshot().unwrap();
    let (position, size) = (button.absolute_position(), button.size());
    let x = (position.x + dx).round() as usize;
    let y = (position.y + size.height / 2.).round() as usize;
    let pixel = shot.as_slice()[y * shot.width() as usize + x];
    pixel.r > 150 && pixel.g > 130
}

fn click(app: &App, element: &ElementHandle) {
    let (position, size) = (element.absolute_position(), element.size());
    let position =
        LogicalPosition::new(position.x + size.width / 2., position.y + size.height / 2.);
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
    // The pointer moves away so that no hover state is left behind.
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(5., 5.),
    });
}

fn tab(app: &App) {
    let window = app.window();
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Tab.into(),
    });
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Tab.into(),
    });
}

#[test]
fn a_clicked_button_shows_no_ring_but_tab_does() {
    let app = welcome();
    let start = button(&app, "Get started");
    assert!(
        !ring_drawn(&app, &start),
        "no ring before anything happened"
    );

    click(&app, &start);
    assert!(!ring_drawn(&app, &start), "a click leaves no ring");

    let mut shown = false;
    for _ in 0..30 {
        tab(&app);
        if ring_drawn(&app, &start) {
            shown = true;
            break;
        }
    }
    assert!(shown, "Tab focus shows the ring");
}

/// Opens Options on the Launcher page, which has the auto-update switch.
fn launcher_options() -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(4);
    app.set_launcher_view(1);
    app.set_options_tab(7);
    // Options fades in, so the mock clock runs past it before anything is sampled.
    for _ in 0..40 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
        slint::platform::update_timers_and_animations();
    }
    app
}

fn press(app: &App, text: impl Into<slint::SharedString>) {
    let text = text.into();
    let window = app.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

/// Tabs until the ring shows on the element, which `ring` measures.
fn tab_to(app: &App, ring: impl Fn() -> bool) {
    for _ in 0..60 {
        tab(app);
        if ring() {
            return;
        }
    }
    panic!("Tab never reached the element");
}

#[test]
fn tab_reaches_a_switch_and_space_toggles_it() {
    let app = launcher_options();
    let toggled = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = toggled.clone();
    app.global::<ContentInfo>()
        .on_auto_update_toggled(move |on| sink.borrow_mut().push(on));
    let found: Vec<_> =
        ElementHandle::find_by_accessible_label(&app, "Automatically update the game")
            .filter(|e| e.accessible_role() == Some(AccessibleRole::Switch))
            .collect();
    assert_eq!(found.len(), 1, "one auto-update switch");
    let switch = &found[0];
    assert!(!ring_drawn(&app, switch), "no ring before Tab");

    click(&app, switch);
    assert_eq!(toggled.borrow().len(), 1, "a click toggles");
    assert!(!ring_drawn(&app, switch), "a click leaves no ring");

    tab_to(&app, || ring_drawn(&app, switch));
    press(&app, " ");
    assert_eq!(toggled.borrow().len(), 2, "Space toggles");
}

#[test]
fn tab_reaches_a_nav_item_and_enter_and_space_select_it() {
    let app = launcher_options();
    let item = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .find(|e| e.accessible_role() == Some(AccessibleRole::Tab))
            .unwrap_or_else(|| panic!("no nav item {label:?}"))
    };
    let (storage, gameplay) = (item("Storage"), item("Gameplay"));
    assert!(!ring_at(&app, &storage, 1.), "no ring before Tab");

    tab_to(&app, || ring_at(&app, &storage, 1.));
    press(&app, "\n");
    assert_eq!(app.get_options_tab(), 8, "Enter selects the focused item");

    tab_to(&app, || ring_at(&app, &gameplay, 1.));
    press(&app, " ");
    assert_eq!(app.get_options_tab(), 0, "Space selects the focused item");
}
