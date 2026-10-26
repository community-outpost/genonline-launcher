//! Frameless, fixed-size window chrome: the screens draw their own title area (`Chrome` in
//! `ui/components/window.slint`); this wires its drag region, Minimise and Close to the winit
//! window. The window cannot be resized or maximised.

use crate::{App, Chrome, Prefs};
use generals_online_prototype::log;
use slint::{
    CloseRequestResponse, ComponentHandle,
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

/// The question the window-close request asks while Options has unapplied changes.
pub const CLOSE_PROMPT: i32 = 5;
/// The launcher stage of the `App` (the Options view only exists there).
const LAUNCHER_STAGE: i32 = 3;
/// `launcher-view` of Options.
const OPTIONS_VIEW: i32 = 1;

/// What a close request does (`MainWindow.OnClosing`: while the Options page has unapplied
/// changes the window asks first; every other page closes at once).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    Close,
    /// Keep the window and show the Discard / Stay question in the Options action bar.
    AskFirst,
}

pub fn close_action(stage: i32, launcher_view: i32, unapplied_changes: bool) -> CloseAction {
    if stage == LAUNCHER_STAGE && launcher_view == OPTIONS_VIEW && unapplied_changes {
        CloseAction::AskFirst
    } else {
        CloseAction::Close
    }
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

    // Every close (our Close button, Alt+F4, the taskbar) arrives here; with unapplied changes
    // in Options the window stays and asks first. "Discard and close" discards and closes again.
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return CloseRequestResponse::HideWindow;
        };
        let changes = ui.global::<Prefs>().get_has_changes();
        match close_action(ui.get_stage(), ui.get_launcher_view(), changes) {
            CloseAction::Close => CloseRequestResponse::HideWindow,
            CloseAction::AskFirst => {
                ui.set_options_prompt(CLOSE_PROMPT);
                CloseRequestResponse::KeepWindowShown
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_options_with_unapplied_changes_asks_before_closing() {
        // Options with changes: ask.
        assert_eq!(close_action(3, 1, true), CloseAction::AskFirst);
        // Options without changes, the home with a stale flag, and the setup stages close.
        assert_eq!(close_action(3, 1, false), CloseAction::Close);
        assert_eq!(close_action(3, 0, true), CloseAction::Close);
        assert_eq!(close_action(0, 1, true), CloseAction::Close);
        assert_eq!(close_action(2, 0, false), CloseAction::Close);
    }
}
