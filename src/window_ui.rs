//! Frameless window chrome: the screens draw their own title area (`Chrome` in
//! `ui/components/window.slint`); this wires its drag region, double-click maximise, resize
//! border, Minimise and Close to the winit window.

use crate::{App, Chrome};
use generals_online_prototype::log;
use slint::{
    ComponentHandle,
    winit_030::{EventResult, WinitWindowAccessor, winit},
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use winit::window::{ResizeDirection, WindowAttributes};

/// Two presses on the title area within this time toggle maximise (the Windows default).
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// Window attributes for the frameless window: keep the Windows 11 shadow and rounded corners
/// that a window without decorations would otherwise lose.
pub fn window_attributes(attributes: WindowAttributes) -> WindowAttributes {
    #[cfg(windows)]
    {
        use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
        attributes
            .with_undecorated_shadow(true)
            .with_corner_preference(CornerPreference::Round)
    }
    #[cfg(not(windows))]
    attributes
}

/// The resize directions of `Chrome.resize`, in its order.
fn direction(index: i32) -> Option<ResizeDirection> {
    Some(match index {
        0 => ResizeDirection::North,
        1 => ResizeDirection::South,
        2 => ResizeDirection::East,
        3 => ResizeDirection::West,
        4 => ResizeDirection::NorthEast,
        5 => ResizeDirection::NorthWest,
        6 => ResizeDirection::SouthEast,
        7 => ResizeDirection::SouthWest,
        _ => return None,
    })
}

fn toggle_maximized(ui: &App) {
    let maximized = !ui.window().is_maximized();
    ui.window().set_maximized(maximized);
    ui.global::<Chrome>().set_maximized(maximized);
}

pub fn wire(ui: &App) {
    let chrome = ui.global::<Chrome>();
    let last_press: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    let weak = ui.as_weak();
    chrome.on_drag(move || {
        let Some(ui) = weak.upgrade() else { return };
        let now = Instant::now();
        if last_press
            .get()
            .is_some_and(|t| now.duration_since(t) <= DOUBLE_CLICK)
        {
            last_press.set(None);
            toggle_maximized(&ui);
            return;
        }
        last_press.set(Some(now));
        let result = ui.window().with_winit_window(|w| w.drag_window());
        if let Some(Err(error)) = result {
            log::warning("Window", &format!("Could not move the window: {error}"));
        }
    });

    let weak = ui.as_weak();
    chrome.on_resize(move |index| {
        let (Some(ui), Some(direction)) = (weak.upgrade(), direction(index)) else {
            return;
        };
        let result = ui
            .window()
            .with_winit_window(|w| w.drag_resize_window(direction));
        if let Some(Err(error)) = result {
            log::warning("Window", &format!("Could not resize the window: {error}"));
        }
    });

    let weak = ui.as_weak();
    chrome.on_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });

    // The same path as the system close: close-requested handling, then the window hides and
    // `run` returns.
    let weak = ui.as_weak();
    chrome.on_close(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::CloseRequested);
        }
    });

    // Keep the resize border in step with maximise from the keyboard or Aero Snap.
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |window, event| {
        if matches!(event, winit::event::WindowEvent::Resized(_))
            && let Some(ui) = weak.upgrade()
        {
            ui.global::<Chrome>().set_maximized(window.is_maximized());
        }
        EventResult::Propagate
    });
}
