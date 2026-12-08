//! A mouse click leaves no focus ring behind, because a leftover ring reads as a glow around the
//! button on the next screen.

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
    app.window().set_size(slint::LogicalSize::new(1138., 640.));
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
    slint::platform::update_timers_and_animations();
    let shot = app.window().take_snapshot().unwrap();
    let (position, size) = (button.absolute_position(), button.size());
    let x = (position.x - 2.).round() as usize;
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
