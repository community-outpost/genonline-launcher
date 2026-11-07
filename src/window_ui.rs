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
        // Windows moves the window in its own modal loop until the button is released; the timer
        // keeps the animations and the rendering going meanwhile.
        #[cfg(windows)]
        move_frames::start(&ui);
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

/// Frames while the window is dragged. `drag_window` hands the move to Windows' modal move loop,
/// which runs until the mouse button is released; the winit event loop (and with it Slint's timers,
/// animations and redraws) waits for it, so the radar and everything animated froze. The modal loop
/// still dispatches `WM_TIMER`, so a timer with a callback started right before the drag advances
/// Slint's timers and animations and requests a frame every 16 ms, and stops itself once the drag
/// button is up.
#[cfg(windows)]
mod move_frames {
    use crate::App;
    use slint::{
        ComponentHandle,
        winit_030::{
            WinitWindowAccessor,
            winit::raw_window_handle::{HasWindowHandle, RawWindowHandle},
        },
    };
    use std::cell::RefCell;
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY, VK_LBUTTON, VK_RBUTTON},
            WindowsAndMessaging::{GetSystemMetrics, KillTimer, SM_SWAPBUTTON, SetTimer},
        },
    };

    /// About 60 frames a second.
    pub const FRAME_MS: u32 = 16;
    /// The timer's id on the launcher window ("GO").
    const TIMER_ID: usize = 0x474F;

    thread_local! {
        /// The window the running timer draws (the UI thread's only window).
        static WINDOW: RefCell<Option<slint::Weak<App>>> = const { RefCell::new(None) };
    }

    /// The physical button that holds the drag: the left one, or the right one when the user
    /// swapped the buttons (`GetAsyncKeyState` reads physical buttons).
    pub fn drag_button(swapped: bool) -> VIRTUAL_KEY {
        if swapped { VK_RBUTTON } else { VK_LBUTTON }
    }

    pub fn start(ui: &App) {
        let hwnd = ui
            .window()
            .with_winit_window(|w| match w.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(handle)) => Some(handle.hwnd.get() as HWND),
                _ => None,
            });
        let Some(Some(hwnd)) = hwnd else { return };
        WINDOW.with(|window| *window.borrow_mut() = Some(ui.as_weak()));
        // Restarting the same id only resets its interval.
        unsafe { SetTimer(hwnd, TIMER_ID, FRAME_MS, Some(tick)) };
    }

    unsafe extern "system" fn tick(hwnd: HWND, _message: u32, id: usize, _time: u32) {
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let held =
            unsafe { GetAsyncKeyState(i32::from(drag_button(swapped))) } as u16 & 0x8000 != 0;
        let window = WINDOW.with(|window| window.borrow().as_ref().and_then(|w| w.upgrade()));
        let Some(ui) = window.filter(|_| held) else {
            unsafe { KillTimer(hwnd, id) };
            WINDOW.with(|window| *window.borrow_mut() = None);
            return;
        };
        slint::platform::update_timers_and_animations();
        ui.window().request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_drag_follows_the_physical_primary_button() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_LBUTTON, VK_RBUTTON};
        assert_eq!(move_frames::drag_button(false), VK_LBUTTON);
        assert_eq!(move_frames::drag_button(true), VK_RBUTTON);
        const { assert!(move_frames::FRAME_MS <= 17, "about 60 frames a second") };
    }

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
