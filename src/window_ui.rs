//! Frameless, fixed-size window chrome: the screens draw their own title area (`Chrome` in
//! `ui/components/window.slint`); this wires its drag region, Minimise and Close to the winit
//! window. The window cannot be resized or maximised.

use crate::{App, Chrome, Prefs, Theme};
use generals_online_prototype::log;
use slint::{
    CloseRequestResponse, ComponentHandle,
    winit_030::{EventResult, WinitWindowAccessor, winit},
};
use std::sync::atomic::{AtomicBool, Ordering};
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

/// How much larger than the design size the whole UI is drawn: the text and the controls are
/// sized for a 1120 x 700 window, which is small on a full HD screen.
pub const UI_SCALE: f64 = 1.2;
/// The design size of the window (`ui/app.slint`), in logical pixels.
const DESIGN_SIZE: (f64, f64) = (1120.0, 700.0);
/// What the window leaves free of the screen: room for the taskbar and a margin.
const SCREEN_FIT: (f64, f64) = (0.96, 0.88);

/// The scale factor to draw with: [`UI_SCALE`] times the system's own factor, but never more than
/// what lets the whole window fit the screen, and not below the system's factor while the design
/// size fits the screen at that factor. A screen the design size does not fit (a portrait 1080 px
/// wide one, for example) draws smaller, so the whole window fits it, down to half the system's
/// factor. `screen` is in physical pixels.
pub fn ui_scale(system: f64, screen: (f64, f64)) -> f64 {
    let wanted = system * UI_SCALE;
    let fits =
        (screen.0 * SCREEN_FIT.0 / DESIGN_SIZE.0).min(screen.1 * SCREEN_FIT.1 / DESIGN_SIZE.1);
    let whole = (screen.0 / DESIGN_SIZE.0).min(screen.1 / DESIGN_SIZE.1);
    if whole < system {
        return fits.max(system * 0.5);
    }
    wanted.min(fits).max(system)
}

/// The system's scale factor and the primary screen's size in physical pixels.
#[cfg(windows)]
fn system_display() -> Option<(f64, (f64, f64))> {
    use windows_sys::Win32::{
        Graphics::Gdi::{GetDC, GetDeviceCaps, LOGPIXELSX, ReleaseDC},
        UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
    };
    // SAFETY: the screen device context is released again, and the metrics are plain reads.
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let dpi = GetDeviceCaps(dc, LOGPIXELSX as i32);
        ReleaseDC(std::ptr::null_mut(), dc);
        let (width, height) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        (dpi > 0 && width > 0 && height > 0)
            .then(|| (f64::from(dpi) / 96.0, (f64::from(width), f64::from(height))))
    }
}

/// The player set `SLINT_SCALE_FACTOR`: the factor stays as set, on every screen.
static PLAYER_SCALE: AtomicBool = AtomicBool::new(false);

/// Whether the window has to be drawn with another factor: they differ by more than a hundredth.
fn needs_rescale(current: f64, wanted: f64) -> bool {
    (current - wanted).abs() >= 0.01
}

/// Draws the window with the factor that suits the screen it is on: the screen's own factor
/// (`monitor_scale`) times [`UI_SCALE`], fitted to the screen (`screen` in physical pixels), and
/// asks for the design size again so the window keeps its logical size. Slint ignores the system's
/// scale changes while `SLINT_SCALE_FACTOR` is set, so the factor is dispatched here.
fn rescale(window: &slint::Window, monitor_scale: f64, screen: Option<(f64, f64)>) {
    let wanted = screen.map_or(monitor_scale * UI_SCALE, |screen| {
        ui_scale(monitor_scale, screen)
    });
    if !needs_rescale(f64::from(window.scale_factor()), wanted) {
        return;
    }
    log::info(
        "Window",
        &format!("Scale {wanted:.2} (screen {monitor_scale:.2})"),
    );
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
        scale_factor: wanted as f32,
    });
    window.set_size(slint::LogicalSize::new(
        DESIGN_SIZE.0 as f32,
        DESIGN_SIZE.1 as f32,
    ));
}

/// Moves the window back inside the screen it is on when it reaches past an edge (after it was
/// drawn at another size for that screen).
fn keep_on_screen(window: &slint::Window) {
    let _ = window.with_winit_window(|w| {
        let monitor = w.current_monitor()?;
        let (origin, area) = (monitor.position(), monitor.size());
        let (at, size) = (w.outer_position().ok()?, w.outer_size());
        let clamp = |at: i32, size: u32, origin: i32, area: u32| {
            let far = origin + i32::try_from(area).ok()?;
            let size = i32::try_from(size).ok()?;
            Some(at.min(far - size).max(origin))
        };
        let x = clamp(at.x, size.width, origin.x, area.width)?;
        let y = clamp(at.y, size.height, origin.y, area.height)?;
        if (x, y) != (at.x, at.y) {
            w.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
        }
        Some(())
    });
}

/// The size of the screen the window is on, in physical pixels.
fn current_screen(window: &winit::window::Window) -> Option<(f64, f64)> {
    let size = window.current_monitor()?.size();
    Some((f64::from(size.width), f64::from(size.height)))
}

/// Keeps the window right when it opens on, or moves to, a screen with another scaling: Windows
/// reports the new factor (`WM_DPICHANGED`), and the window is drawn with the factor of that screen
/// at the design size, in place of the factor of the screen it started on.
fn follow_screen_scale(ui: &App) {
    if PLAYER_SCALE.load(Ordering::Relaxed) {
        return;
    }
    let weak = ui.as_weak();
    // The screen the window was last fitted to: a move to another screen with the same scaling
    // (a portrait one beside a wide one) sends no scale change, so a move checks it too.
    let last_screen = std::cell::Cell::new(None::<(f64, f64)>);
    ui.window().on_winit_window_event(move |window, event| {
        if let winit::event::WindowEvent::Moved(_) = event {
            if let Some((scale, screen)) =
                window.with_winit_window(|w| (w.scale_factor(), current_screen(w)))
                && screen != last_screen.get()
            {
                last_screen.set(screen);
                rescale(window, scale, screen);
                keep_on_screen(window);
            }
            return EventResult::Propagate;
        }
        let winit::event::WindowEvent::ScaleFactorChanged { scale_factor, .. } = event else {
            return EventResult::Propagate;
        };
        let screen = window.with_winit_window(current_screen).flatten();
        rescale(window, *scale_factor, screen);
        // The system resizes the window itself after this event: ask again once it is done.
        let weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().set_size(slint::LogicalSize::new(
                    DESIGN_SIZE.0 as f32,
                    DESIGN_SIZE.1 as f32,
                ));
            }
        });
        EventResult::PreventDefault
    });
    // The window may open on a screen other than the one the start-up factor came from.
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(250), move || {
        let Some(ui) = weak.upgrade() else { return };
        let window = ui.window();
        if let Some((scale, screen)) =
            window.with_winit_window(|w| (w.scale_factor(), current_screen(w)))
        {
            rescale(window, scale, screen);
        }
    });
}

/// Makes the window and everything in it [`UI_SCALE`] larger: sets the scale factor Slint's winit
/// backend draws with (`SLINT_SCALE_FACTOR`), before the window exists. A factor the player set
/// stays. The factor of the primary screen starts the window; [`follow_screen_scale`] corrects it
/// for the screen the window is on, and when it moves to another screen.
pub fn apply_ui_scale() {
    if std::env::var_os("SLINT_SCALE_FACTOR").is_some() {
        PLAYER_SCALE.store(true, Ordering::Relaxed);
        return;
    }
    #[cfg(windows)]
    if let Some((system, screen)) = system_display() {
        let scale = ui_scale(system, screen);
        log::info(
            "Window",
            &format!(
                "Scale {scale:.2} (system {system:.2}, screen {} x {})",
                screen.0, screen.1
            ),
        );
        // SAFETY: called once at start-up, before the window and the workers that read the
        // environment exist.
        unsafe { std::env::set_var("SLINT_SCALE_FACTOR", format!("{scale:.3}")) };
    }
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

/// Whether Windows plays animations in windows: Settings > Accessibility > Visual effects >
/// Animation effects (`SPI_GETCLIENTAREAANIMATION`, Windows Vista and later). Animations stay on
/// when the setting cannot be read.
#[cfg(windows)]
fn animations_enabled() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut enabled = 1i32;
    // SAFETY: the action writes one BOOL to the pointer, which stays valid for the call.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0)
    };
    ok == 0 || enabled != 0
}

#[cfg(not(windows))]
fn animations_enabled() -> bool {
    true
}

/// How often the launcher reads the animation setting again while it runs.
const ANIMATION_SETTING_POLL: std::time::Duration = std::time::Duration::from_secs(2);

thread_local! {
    /// The timer that follows the animation setting; it lives as long as the UI thread.
    static ANIMATION_TIMER: slint::Timer = slint::Timer::default();
}

/// Turns the launcher's animations off while Windows has them off, and follows a change of the
/// setting while the launcher runs. The winit backend does not pass `WM_SETTINGCHANGE` on, so the
/// setting is read again every [`ANIMATION_SETTING_POLL`].
fn follow_animation_setting(ui: &App) {
    let apply = |ui: &App| {
        let reduce = !animations_enabled();
        let theme = ui.global::<Theme>();
        if theme.get_reduce_motion() != reduce {
            log::info(
                "Window",
                if reduce {
                    "Animations off (Windows setting)"
                } else {
                    "Animations on"
                },
            );
            theme.set_reduce_motion(reduce);
        }
    };
    apply(ui);
    let weak = ui.as_weak();
    ANIMATION_TIMER.with(|timer| {
        timer.start(
            slint::TimerMode::Repeated,
            ANIMATION_SETTING_POLL,
            move || {
                if let Some(ui) = weak.upgrade() {
                    apply(&ui);
                }
            },
        );
    });
}

pub fn wire(ui: &App) {
    follow_screen_scale(ui);
    follow_animation_setting(ui);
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
/// animations and redraws) waits for it, so everything animated would freeze. The modal loop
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

    #[test]
    fn the_ui_is_drawn_larger_but_always_fits_the_screen() {
        // Full HD at 100%: 1.2 fits (1344 x 840).
        assert!((ui_scale(1.0, (1920.0, 1080.0)) - 1.2).abs() < 1e-9);
        // A 1366 x 768 laptop has no room to grow (the height decides): the design size stays.
        assert_eq!(ui_scale(1.0, (1366.0, 768.0)), 1.0);
        // A 1600 x 900 screen grows only as far as the window fits (1.13 high).
        let small = ui_scale(1.0, (1600.0, 900.0));
        assert!(small > 1.0 && small < 1.2, "{small}");
        assert!(1120.0 * small <= 1600.0 && 700.0 * small <= 900.0);
        // A screen that cannot hold the design size draws smaller, so the window fits it: a
        // portrait screen 1080 px wide, and a 1024 x 600 netbook.
        let portrait = ui_scale(1.0, (1080.0, 1920.0));
        assert!(portrait < 1.0 && 1120.0 * portrait <= 1080.0, "{portrait}");
        let netbook = ui_scale(1.0, (1024.0, 600.0));
        assert!(netbook < 1.0 && 700.0 * netbook <= 600.0, "{netbook}");
        // The system's own factor is kept and scaled: 4K at 150% is 1.8, which fits.
        assert!((ui_scale(1.5, (3840.0, 2160.0)) - 1.8).abs() < 1e-9);
        // 125% on full HD would not fit 1.5: it settles where the window fits.
        let scaled = ui_scale(1.25, (1920.0, 1080.0));
        assert!(scaled >= 1.25 && scaled < 1.5, "{scaled}");
    }

    #[test]
    fn each_screen_gets_the_factor_that_suits_it() {
        // 100% on full HD and 200% on 4K draw the window at 1.2 and 2.4, the same logical size.
        let (full_hd, uhd) = (
            ui_scale(1.0, (1920.0, 1080.0)),
            ui_scale(2.0, (3840.0, 2160.0)),
        );
        assert!((full_hd - 1.2).abs() < 1e-9 && (uhd - 2.4).abs() < 1e-9);
        assert!(needs_rescale(full_hd, uhd));
        // The same screen again changes nothing, and a small difference is not worth a redraw.
        assert!(!needs_rescale(full_hd, ui_scale(1.0, (1920.0, 1080.0))));
        assert!(!needs_rescale(1.2, 1.205));
        // A small screen keeps its system factor, which is below what the big one wants.
        assert!(needs_rescale(uhd, ui_scale(1.0, (1366.0, 768.0))));
    }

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
