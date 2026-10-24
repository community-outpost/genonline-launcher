//! Frameless, fixed-size window chrome: the screens draw their own title area (`Chrome` in
//! `ui/components/window.slint`); this wires its drag region, Minimise and Close to the winit
//! window. The window cannot be resized or maximised.

use crate::{App, Chrome};
use generals_online_prototype::log;
use slint::{
    ComponentHandle,
    winit_030::{WinitWindowAccessor, winit},
};
use winit::window::{WindowAttributes, WindowButtons};

/// Window attributes for the frameless window: fixed size, only Minimise and Close, and the
/// Windows 11 shadow and rounded corners that a window without decorations would otherwise lose.
/// Not resizable also keeps Aero Snap and zone tools from stretching it.
pub fn window_attributes(attributes: WindowAttributes) -> WindowAttributes {
    let attributes = attributes
        .with_resizable(false)
        .with_enabled_buttons(WindowButtons::MINIMIZE | WindowButtons::CLOSE);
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

pub fn wire(ui: &App) {
    let chrome = ui.global::<Chrome>();
    let weak = ui.as_weak();
    chrome.on_drag(move || {
        let Some(ui) = weak.upgrade() else { return };
        let result = ui.window().with_winit_window(|w| w.drag_window());
        if let Some(Err(error)) = result {
            log::warning("Window", &format!("Could not move the window: {error}"));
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
}
