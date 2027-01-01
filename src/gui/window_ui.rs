//! Frameless window chrome: the screens draw their own title area and resize edges (`Chrome` in
//! `ui/components/window.slint`). This wires its drag region, its edges, Minimise and Close to the
//! winit window. The window resizes down to its design size and has no maximise button.

use crate::{App, Autoscroll, Chrome, Prefs, Theme};
use genonline_launcher::platform::{
    file_drop::{DropEvent, FileDrop},
    log,
    profile::{self, Profile},
};
use slint::{
    CloseRequestResponse, ComponentHandle,
    winit_030::{EventResult, WinitWindowAccessor, winit},
};
use std::sync::atomic::{AtomicBool, Ordering};
use winit::window::{WindowAttributes, WindowButtons};

/// Window attributes for the frameless window: resizable, only Minimise and Close, the size it
/// opens at, and the Windows 11 shadow and rounded corners that a window without decorations would
/// otherwise lose.
pub fn window_attributes(attributes: WindowAttributes) -> WindowAttributes {
    let attributes = attributes
        .with_resizable(true)
        .with_enabled_buttons(WindowButtons::MINIMIZE | WindowButtons::CLOSE);
    let attributes = match START_SIZE.get() {
        Some(&(width, height)) => {
            attributes.with_inner_size(winit::dpi::PhysicalSize::new(width, height))
        }
        None => attributes,
    };
    // The place the window last had, already brought inside a screen (`restore_place`).
    let attributes = match START_AT.get() {
        Some(&(x, y)) => attributes.with_position(winit::dpi::PhysicalPosition::new(x, y)),
        None => attributes,
    };
    #[cfg(windows)]
    {
        use winit::platform::windows::{Color, CornerPreference, WindowAttributesExtWindows};
        // Files dropped on the window go through `drop_target`: winit's own target writes
        // through a bad pointer on 32-bit Windows.
        // Windows 11's own border is translucent and shows what is behind along the edge, so it
        // gets the theme's line colour.
        attributes
            .with_undecorated_shadow(true)
            .with_corner_preference(CornerPreference::Round)
            .with_border_color(Some(Color::from_rgb(0x2C, 0x3B, 0x3F)))
            .with_drag_and_drop(false)
    }
    #[cfg(not(windows))]
    attributes
}

/// The design size of the window (`ui/app.slint`), in logical pixels.
const DESIGN_SIZE: (f64, f64) = (1024.0, 576.0);
/// What the window leaves free of the screen: room for the taskbar and a margin.
const SCREEN_FIT: (f64, f64) = (0.96, 0.88);

/// The scale factor to draw with: the system's own factor, so the window is 1024 x 576 in the
/// system's units on every screen. A screen too small for that (a 1366 x 768
/// laptop at 125 %, for example) draws smaller, so the whole window fits it, down to half the
/// system's factor. `screen` is in physical pixels.
pub fn ui_scale(system: f64, screen: (f64, f64)) -> f64 {
    let fits =
        (screen.0 * SCREEN_FIT.0 / DESIGN_SIZE.0).min(screen.1 * SCREEN_FIT.1 / DESIGN_SIZE.1);
    system.min(fits).max(system * 0.5)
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

#[derive(Clone, Copy, Debug, PartialEq)]
struct Screen {
    origin: (i32, i32),
    size: (u32, u32),
    scale: f64,
}

impl Screen {
    fn of(monitor: &winit::monitor::MonitorHandle) -> Screen {
        let (origin, size) = (monitor.position(), monitor.size());
        Screen {
            origin: (origin.x, origin.y),
            size: (size.width, size.height),
            scale: monitor.scale_factor(),
        }
    }

    /// The factor the window is drawn with on this screen ([`ui_scale`]).
    fn fit(&self) -> f64 {
        ui_scale(self.scale, (f64::from(self.size.0), f64::from(self.size.1)))
    }
}

/// What the window does after an event: the factor to draw with, and the screen to keep it inside.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Draw {
    factor: f64,
    into: Option<Screen>,
}

/// Decides how the window follows the screens it moves over. While the title bar is dragged the
/// window keeps its size: Windows' move loop places it under the cursor at every step, and a
/// window that shrank or was pulled back mid drag would cross back to the screen it left. Only a
/// scale change keeps the proportions Windows suggests then. On the drop the window is fitted to
/// the screen it ended on and kept inside that same screen.
#[derive(Default)]
struct Follower {
    dragging: bool,
    /// The screen the window was last fitted to.
    fitted: Option<Screen>,
    /// The system's scale factor of the screen the window is on.
    system: f64,
}

impl Follower {
    fn fit(&mut self, screen: Screen) -> Option<Draw> {
        self.fitted = Some(screen);
        self.system = screen.scale;
        Some(Draw {
            factor: screen.fit(),
            into: Some(screen),
        })
    }

    fn opened(&mut self, screen: Screen) -> Option<Draw> {
        self.fit(screen)
    }

    fn begin_drag(&mut self) {
        self.dragging = true;
    }

    /// A move to another screen with the same scaling sends no scale change, so a move outside a
    /// drag (the Win+Shift+Arrow keys) fits the window too.
    fn moved(&mut self, screen: Screen) -> Option<Draw> {
        if self.dragging || self.fitted == Some(screen) {
            return None;
        }
        self.fit(screen)
    }

    /// The system's factor changed to `scale` (`WM_DPICHANGED`) while the window is drawn with
    /// `drawn`.
    fn scale_changed(&mut self, drawn: f64, scale: f64, screen: Option<Screen>) -> Option<Draw> {
        let old = std::mem::replace(&mut self.system, scale);
        match screen {
            Some(screen) if !self.dragging => self.fit(Screen { scale, ..screen }),
            _ if old > 0.0 => Some(Draw {
                factor: drawn * scale / old,
                into: None,
            }),
            _ => None,
        }
    }

    fn end_drag(&mut self, drawn: f64, screen: Screen) -> Option<Draw> {
        self.dragging = false;
        if self.fitted == Some(screen) && !needs_rescale(drawn, screen.fit()) {
            return None;
        }
        self.fit(screen)
    }
}

thread_local! {
    /// How the window follows the screens, and it lives as long as the UI thread.
    static FOLLOWER: std::cell::RefCell<Follower> = std::cell::RefCell::default();
}

/// Where the window goes so it stays inside `screen`: its position `at` moved by as little as
/// takes, and the screen's top left corner when the window is larger than the screen.
fn place(at: (i32, i32), size: (u32, u32), screen: &Screen) -> (i32, i32) {
    let axis = |at: i32, size: u32, origin: i32, area: u32| {
        let far = i64::from(origin) + i64::from(area) - i64::from(size);
        // Between `origin` and `at`, so it stays an i32.
        i64::from(at).min(far).max(i64::from(origin)) as i32
    };
    (
        axis(at.0, size.0, screen.origin.0, screen.size.0),
        axis(at.1, size.1, screen.origin.1, screen.size.1),
    )
}

/// The window's smallest size in physical pixels when it is drawn with `factor`.
fn design_pixels(factor: f64) -> slint::PhysicalSize {
    slint::PhysicalSize::new(
        (DESIGN_SIZE.0 * factor).round() as u32,
        (DESIGN_SIZE.1 * factor).round() as u32,
    )
}

fn current(window: &slint::Window) -> Option<(Screen, f64)> {
    let screen = window
        .with_winit_window(|w| w.current_monitor().map(|m| Screen::of(&m)))
        .flatten()?;
    Some((screen, f64::from(window.scale_factor())))
}

/// Draws the window with `draw.factor` at the logical size it has now (at least the design size),
/// then moves it inside `draw.into`. Slint ignores the system's scale changes while
/// `SLINT_SCALE_FACTOR` is set, so the factor is dispatched here. The system resizes the window
/// itself after a scale change, so the size and the place are asked for again once it is done.
fn apply(ui: &App, draw: Draw) {
    let window = ui.window();
    // In physical pixels: Slint turns a logical size into pixels with the system's factor, not
    // with the one it draws with, which left the window at the design size around larger content.
    let logical = window.size().to_logical(window.scale_factor());
    let design = slint::PhysicalSize::new(
        (f64::from(logical.width).max(DESIGN_SIZE.0) * draw.factor).round() as u32,
        (f64::from(logical.height).max(DESIGN_SIZE.1) * draw.factor).round() as u32,
    );
    if needs_rescale(f64::from(window.scale_factor()), draw.factor) {
        log::info("Window", &format!("Scale {:.2}", draw.factor));
        window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
            scale_factor: draw.factor as f32,
        });
        window.set_size(design);
    }
    let weak = ui.as_weak();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = weak.upgrade() else { return };
        let window = ui.window();
        window.set_size(design);
        let Some(screen) = draw.into else { return };
        let _ = window.with_winit_window(|w| {
            let at = w.outer_position().ok()?;
            let size = w.outer_size();
            let to = place((at.x, at.y), (size.width, size.height), &screen);
            if to != (at.x, at.y) {
                w.set_outer_position(winit::dpi::PhysicalPosition::new(to.0, to.1));
            }
            Some(())
        });
    });
}

fn follow(ui: &App, decide: impl FnOnce(&mut Follower) -> Option<Draw>) {
    if !follows_screens(
        PLAYER_SCALE.load(Ordering::Relaxed),
        ui.window().is_minimized(),
    ) {
        return;
    }
    // The borrow ends before drawing, which sends window events of its own.
    if let Some(draw) = FOLLOWER.with(|f| decide(&mut f.borrow_mut())) {
        apply(ui, draw);
    }
}

/// Whether the window follows the screens' scaling now. A factor the player set stays. A minimised
/// window does not follow either: Windows parks it at (-32000, -32000) in a placeholder size and
/// ignores a resize, so a factor dispatched then drew that placeholder larger than its buffer and
/// the software renderer panicked. The Moved and Resized events of the restore fit it again.
fn follows_screens(player_scale: bool, minimized: bool) -> bool {
    !player_scale && !minimized
}

/// The title bar drag ended (the button is up): fits the window to the screen it was dropped on.
fn drag_ended(ui: &App) {
    remember_place(ui.window());
    let Some((screen, drawn)) = current(ui.window()) else {
        FOLLOWER.with(|f| f.borrow_mut().dragging = false);
        return;
    };
    follow(ui, |f| f.end_drag(drawn, screen));
}

/// Within this distance (logical px) of the press, autoscroll stands still.
const AUTOSCROLL_DEAD_ZONE: f32 = 12.0;
/// The fastest autoscroll, in logical px per 16 ms tick (about 3000 px a second).
const AUTOSCROLL_MAX_STEP: f32 = 48.0;

/// How far an autoscrolling list moves per tick for the pointer `offset` px below (positive) or
/// above the press: nothing near it, then a quarter of the distance beyond, up to the cap.
fn autoscroll_step(offset: f32) -> f32 {
    let beyond = (offset.abs() - AUTOSCROLL_DEAD_ZONE).max(0.0);
    (beyond / 4.0).min(AUTOSCROLL_MAX_STEP).copysign(offset)
}

fn autoscroll(ui: &App, pressed: bool) {
    let autoscroll = ui.global::<Autoscroll>();
    if pressed {
        let (x, y) = CURSOR.with(std::cell::Cell::get);
        autoscroll.set_origin_x(x);
        autoscroll.set_origin_y(y);
    }
    autoscroll.set_step(0.0);
    autoscroll.set_active(pressed);
    // Slint picks the cursor again only on a pointer event: one where the pointer is, so the
    // scroll cursor shows at the press and goes at the release without waiting for a move.
    let (x, y) = CURSOR.with(std::cell::Cell::get);
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(x, y),
        });
}

/// Gives `files` the drags onto the window through the platform's file drop adapter: it answers
/// whether the files are welcome. The adapter gets every event of the window
/// ([`forward_to_file_drop`]) and lives until the window is gone (`WindowEvent::Destroyed`) or, at
/// the latest, with the UI thread.
fn accept_dropped_files(ui: &App, files: impl Fn(DropEvent) -> bool + 'static) {
    let _ = ui;
    let file_drop = profile::Active::file_drop(Box::new(files));
    FILE_DROP.with(|slot| *slot.borrow_mut() = Some(Box::new(file_drop)));
}

/// Hands an event of the window to the file drop adapter kept by [`accept_dropped_files`].
fn forward_to_file_drop(window: &slint::Window, event: &winit::event::WindowEvent) {
    window.with_winit_window(|native| {
        FILE_DROP.with(|slot| {
            if let Some(file_drop) = slot.borrow().as_ref() {
                file_drop.window_event(native, event);
            }
        })
    });
}

/// Keeps the window right when it opens on, or moves to, a screen with another scaling or size:
/// the window is drawn with the factor of that screen at the design size (see [`Follower`]).
/// `focused` runs whenever the window gets the focus.
fn follow_screen_scale(ui: &App, focused: impl Fn() + 'static) {
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |window, event| {
        let Some(ui) = weak.upgrade() else {
            return EventResult::Propagate;
        };
        forward_to_file_drop(window, event);
        match event {
            winit::event::WindowEvent::Focused(true) => {
                // Wayland and X11 (e.g. Xwayland) may not say that a minimised window is back:
                // Slint's flag would stay set, the next Minimise would change nothing and the
                // animations would stay paused. Skip this while the window is still minimised, as
                // Openbox and Metacity send Focused(true) right after Minimise.
                #[cfg(not(windows))]
                if window.with_winit_window(|w| w.is_minimized() != Some(true)) == Some(true) {
                    window.set_minimized(false);
                }
                FOCUSED.with(|f| f.set(true));
                focused();
            }
            winit::event::WindowEvent::Focused(false) => {
                FOCUSED.with(|f| f.set(false));
                autoscroll(&ui, false);
            }
            // Middle button autoscroll: the rows never see the middle button, so none grabs it.
            winit::event::WindowEvent::MouseInput {
                state,
                button: winit::event::MouseButton::Middle,
                ..
            } => {
                autoscroll(&ui, *state == winit::event::ElementState::Pressed);
                return EventResult::PreventDefault;
            }
            // Any other button event reaches Slint, which then has the button right again. After a
            // hand-over with no pointer leave (macOS may send none), the old press is dropped
            // first, or this press would go to the drag area or edge.
            winit::event::WindowEvent::MouseInput { state, .. } => {
                if HANDED_OVER.with(|handed| handed.replace(false))
                    && *state == winit::event::ElementState::Pressed
                {
                    window.dispatch_event(slint::platform::WindowEvent::PointerExited);
                }
            }
            // The system takes the pointer as a move or resize starts, so this drops the press.
            // Slint's backend still takes the button for held and ignores later leaves too, so
            // those are passed on as well, or a highlight would stay.
            winit::event::WindowEvent::CursorLeft { .. }
                if HANDED_OVER.with(std::cell::Cell::get) =>
            {
                // Queued, to come after the pointer move Slint's backend may still hold back.
                let _ = weak.upgrade_in_event_loop(|ui| {
                    // Not once a button event has arrived: this would drop its press.
                    if HANDED_OVER.with(std::cell::Cell::get) {
                        ui.window()
                            .dispatch_event(slint::platform::WindowEvent::PointerExited);
                    }
                });
            }
            winit::event::WindowEvent::CursorMoved { position, .. } => {
                let cursor = position.to_logical::<f32>(f64::from(window.scale_factor()));
                CURSOR.with(|c| c.set((cursor.x, cursor.y)));
                let autoscroll = ui.global::<Autoscroll>();
                if autoscroll.get_active() {
                    autoscroll.set_step(autoscroll_step(cursor.y - autoscroll.get_origin_y()));
                }
            }
            winit::event::WindowEvent::Destroyed => {
                FILE_DROP.with(|slot| slot.borrow_mut().take());
            }
            // An edge drag saves once on the release, and a resize by Snap or by keys saves here.
            winit::event::WindowEvent::Resized(_) => {
                if !FOLLOWER.with(|f| f.borrow().dragging) {
                    remember_place(window);
                }
                // A restore from the taskbar: the screen may have changed while it was minimised.
                if let Some((screen, _)) = current(window) {
                    follow(&ui, |f| f.moved(screen));
                }
            }
            winit::event::WindowEvent::Moved(_) => {
                // A drag saves once on the drop, and a move by keys or by the system saves here.
                if !FOLLOWER.with(|f| f.borrow().dragging) {
                    remember_place(window);
                }
                if let Some((screen, _)) = current(window) {
                    follow(&ui, |f| f.moved(screen));
                }
            }
            winit::event::WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if PLAYER_SCALE.load(Ordering::Relaxed) {
                    return EventResult::Propagate;
                }
                let screen = current(window).map(|(screen, _)| screen);
                let drawn = f64::from(window.scale_factor());
                follow(&ui, |f| f.scale_changed(drawn, *scale_factor, screen));
                return EventResult::PreventDefault;
            }
            _ => {}
        }
        EventResult::Propagate
    });
    // The window may open on a screen other than the one the start-up factor came from.
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(250), move || {
        let Some(ui) = weak.upgrade() else { return };
        if let Some((screen, _)) = current(ui.window()) {
            follow(&ui, |f| f.opened(screen));
        }
    });
}

/// Draws the window and everything in it at [`ui_scale`]: sets the scale factor Slint's winit
/// backend draws with (`SLINT_SCALE_FACTOR`), before the window exists. A factor the player set
/// stays, and the factor of the primary screen starts the window until [`follow_screen_scale`]
/// corrects it for the screen the window is on and when it moves to another screen.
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

/// The settings file the window place is saved to, set once by [`restore_place`].
static PLACE_FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
/// Where the window opens, in physical pixels, when a place was saved.
static START_AT: std::sync::OnceLock<(i32, i32)> = std::sync::OnceLock::new();
/// The size the window opens at, in physical pixels.
static START_SIZE: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();

/// Reads the window place saved when the window last moved or resized and works out its size and
/// where it opens, inside a screen that shows it now. Runs after [`apply_ui_scale`] and before the
/// window exists, since [`window_attributes`] reads it.
pub fn restore_place(settings: std::path::PathBuf) {
    use genonline_launcher::launcher::window_place;
    let saved = window_place::load(&settings);
    if let Some((areas, primary)) = work_areas() {
        let factor = std::env::var("SLINT_SCALE_FACTOR")
            .ok()
            .and_then(|factor| factor.parse::<f64>().ok())
            .unwrap_or(1.0);
        let min = design_pixels(factor);
        let size = window_place::start_size(saved, primary, (min.width, min.height));
        let _ = START_SIZE.set(size);
        if let Some(saved) = saved {
            let place = window_place::WindowPlace {
                width: size.0,
                height: size.1,
                ..saved
            };
            let _ = START_AT.set(window_place::restore(place, &areas, primary));
        }
    }
    let _ = PLACE_FILE.set(settings);
}

/// Saves where the window is now, unless it is minimised, so the next start opens it there.
fn remember_place(window: &slint::Window) {
    use genonline_launcher::launcher::window_place::{self, WindowPlace};
    let Some(path) = PLACE_FILE.get() else { return };
    let place = window
        .with_winit_window(|w| {
            if w.is_minimized() == Some(true) {
                return None;
            }
            let (at, size) = (w.outer_position().ok()?, w.outer_size());
            Some(WindowPlace {
                x: at.x,
                y: at.y,
                width: size.width,
                height: size.height,
            })
        })
        .flatten();
    if let Some(place) = place
        && let Err(error) = window_place::save(path, place)
    {
        log::warning(
            "Window",
            &format!("Could not save the window place: {error}"),
        );
    }
}

/// The work area of every screen and of the primary screen, in physical pixels.
#[cfg(windows)]
fn work_areas() -> Option<(
    Vec<genonline_launcher::launcher::window_place::Area>,
    genonline_launcher::launcher::window_place::Area,
)> {
    use genonline_launcher::launcher::window_place::Area;
    use windows_sys::Win32::{
        Foundation::{LPARAM, RECT},
        Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
        UI::WindowsAndMessaging::MONITORINFOF_PRIMARY,
    };
    struct Found {
        areas: Vec<Area>,
        primary: Option<Area>,
    }
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        // SAFETY: `data` is the `Found` that `work_areas` passes and outlives the enumeration,
        // and `info` is a plain struct with its size set.
        unsafe {
            let found = &mut *(data as *mut Found);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) != 0 {
                let work = info.rcWork;
                let area = Area {
                    x: work.left,
                    y: work.top,
                    width: (work.right - work.left).max(0) as u32,
                    height: (work.bottom - work.top).max(0) as u32,
                };
                if info.dwFlags & MONITORINFOF_PRIMARY != 0 {
                    found.primary = Some(area);
                }
                found.areas.push(area);
            }
        }
        1
    }
    let mut found = Found {
        areas: Vec::new(),
        primary: None,
    };
    // SAFETY: the callback only touches `found`, which lives until the call returns.
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(each),
            &mut found as *mut Found as LPARAM,
        );
    }
    let primary = found.primary.or_else(|| found.areas.first().copied())?;
    Some((found.areas, primary))
}

#[cfg(not(windows))]
fn work_areas() -> Option<(
    Vec<genonline_launcher::launcher::window_place::Area>,
    genonline_launcher::launcher::window_place::Area,
)> {
    None
}

/// The question the window-close request asks while Options has unapplied changes.
pub const CLOSE_PROMPT: i32 = 5;
/// The launcher stage of the `App` (the Options view only exists there).
const LAUNCHER_STAGE: i32 = 4;
/// `launcher-view` of Options.
const OPTIONS_VIEW: i32 = 1;

/// `App.close-task` while a client download, install, update or repair runs.
pub const CLOSE_TASK_DOWNLOAD: i32 = 1;
/// `App.close-task` while a client folder move runs.
pub const CLOSE_TASK_MOVE: i32 = 2;
/// `App.close-task` while a download runs that the next launcher does not resume: a legacy
/// update or repair, a runtime install or the setup install.
pub const CLOSE_TASK_STOPS: i32 = 3;

/// What a close request does (`MainWindow.OnClosing`: while the Options page has unapplied
/// changes the window asks first, then while a task runs, and otherwise it closes at once).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    Close,
    /// Keep the window and show the Discard / Stay question in the Options action bar.
    AskFirst,
    /// Keep the window and show the Close / Keep open question about the running task.
    AskTask,
}

pub fn close_action(
    stage: i32,
    launcher_view: i32,
    unapplied_changes: bool,
    running_task: i32,
) -> CloseAction {
    if stage == LAUNCHER_STAGE && launcher_view == OPTIONS_VIEW && unapplied_changes {
        CloseAction::AskFirst
    } else if running_task != 0 {
        CloseAction::AskTask
    } else {
        CloseAction::Close
    }
}

/// The task the close question names (`App.close-task`, 0 none). `stops` is a running download
/// the next launcher does not resume, named first because only its question says it stops. A
/// download is named before a folder move because it is the one the player waits for.
pub fn close_task(tasks: &[genonline_launcher::game::resume::Task], stops: bool) -> i32 {
    use genonline_launcher::game::resume::Task;
    if stops {
        CLOSE_TASK_STOPS
    } else if tasks
        .iter()
        .any(|task| matches!(task, Task::ClientInstall { .. }))
    {
        CLOSE_TASK_DOWNLOAD
    } else if tasks.is_empty() {
        0
    } else {
        CLOSE_TASK_MOVE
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

const CLOCK_STEP: std::time::Duration = std::time::Duration::from_millis(33);

thread_local! {
    /// The timer that advances the animation clock, which lives as long as the UI thread.
    static CLOCK_TIMER: slint::Timer = slint::Timer::default();
    /// The window has the keyboard focus (winit's `Focused`).
    static FOCUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// The file drop adapter of the window while the window exists.
    static FILE_DROP: std::cell::RefCell<Option<Box<dyn FileDrop>>> =
        const { std::cell::RefCell::new(None) };
    /// The pointer in the window, in logical px: where a middle button press starts autoscroll.
    static CURSOR: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((0.0, 0.0)) };
    /// The system took the pointer to move or resize the window and may have kept the button
    /// release. Slint then still holds the press, gives the drag area or edge every later click
    /// and ignores the pointer leaving, until the next button event. Never set on Windows.
    static HANDED_OVER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the continuous decoration (the radar sweep, the pings) moves: only while the window is
/// in front, not minimised, no game runs and Windows allows animations. Otherwise the clock stands
/// still and the window draws nothing for it.
pub fn clock_runs(focused: bool, minimized: bool, game_running: bool, reduce_motion: bool) -> bool {
    focused && !minimized && !game_running && !reduce_motion
}

/// Advances `Theme.tick` 30 times a second while [`clock_runs`], and a pause resumes where it stopped.
fn drive_clock(ui: &App) {
    let weak = ui.as_weak();
    let last = std::cell::Cell::new(std::time::Instant::now());
    let was_running = std::cell::Cell::new(None::<bool>);
    let art_scale = std::cell::Cell::new(0.0f32);
    CLOCK_TIMER.with(|timer| {
        timer.start(slint::TimerMode::Repeated, CLOCK_STEP, move || {
            let now = std::time::Instant::now();
            let step = now - last.replace(now);
            let Some(ui) = weak.upgrade() else { return };
            // The radar art follows the scale the window draws with.
            let scale = ui.window().scale_factor();
            if art_scale.replace(scale) != scale {
                crate::gui::radar_art::apply(&ui, scale);
            }
            let theme = ui.global::<Theme>();
            let runs = clock_runs(
                FOCUSED.with(std::cell::Cell::get),
                ui.window().is_minimized(),
                ui.get_game_running(),
                theme.get_reduce_motion(),
            );
            if was_running.replace(Some(runs)) != Some(runs) {
                log::info(
                    "Window",
                    if runs {
                        "Animations run"
                    } else {
                        "Animations paused"
                    },
                );
            }
            if runs {
                let step = i64::try_from(step.as_millis()).unwrap_or(0);
                theme.set_tick(theme.get_tick() + step.min(100));
            }
        });
    });
}

const ANIMATION_SETTING_POLL: std::time::Duration = std::time::Duration::from_secs(2);

thread_local! {
    /// The timer that follows the animation setting, which lives as long as the UI thread.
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

/// Hands the pointer to the system, which moves or resizes the window with it until the button is
/// released. `action` names that in the log when the system refuses.
fn hand_over_pointer(
    ui: &App,
    action: &str,
    start: impl FnOnce(&winit::window::Window) -> Result<(), winit::error::ExternalError>,
) {
    // Windows does it in its own modal loop until the button is released, and the timer keeps the
    // animations and the rendering going meanwhile, and ends the drag.
    #[cfg(windows)]
    {
        FOLLOWER.with(|f| f.borrow_mut().begin_drag());
        move_frames::start(ui);
    }
    #[cfg(not(windows))]
    HANDED_OVER.with(|handed| handed.set(true));
    let result = ui.window().with_winit_window(start);
    if let Some(Err(error)) = result {
        log::warning("Window", &format!("Could not {action} the window: {error}"));
    }
}

/// Wires the window chrome: `focused` runs when the window gets the focus, and `files` takes the
/// files dragged onto it.
/// `tasks` reads the tasks that run now, `stop_tasks` records them for the next launcher
/// right before a close the player confirmed while they run. `stopping_task` tells whether a
/// download runs that no launcher resumes.
pub fn wire(
    ui: &App,
    focused: impl Fn() + 'static,
    files: impl Fn(DropEvent) -> bool + 'static,
    tasks: impl Fn() -> Vec<genonline_launcher::game::resume::Task> + 'static,
    stopping_task: impl Fn() -> bool + 'static,
    stop_tasks: impl Fn() + 'static,
) {
    follow_screen_scale(ui, focused);
    accept_dropped_files(ui, files);
    follow_animation_setting(ui);
    drive_clock(ui);
    // Slint opens the window at the layout's preferred size unless a size is asked for first.
    if let Some(&(width, height)) = START_SIZE.get() {
        ui.window()
            .set_size(slint::PhysicalSize::new(width, height));
    }
    let chrome = ui.global::<Chrome>();
    let weak = ui.as_weak();
    chrome.on_drag(move || {
        let Some(ui) = weak.upgrade() else { return };
        hand_over_pointer(&ui, "move", |w| w.drag_window());
    });

    let weak = ui.as_weak();
    chrome.on_resize(move |edge| {
        use winit::window::ResizeDirection as To;
        let Some(ui) = weak.upgrade() else { return };
        let to = match edge.as_str() {
            "n" => To::North,
            "s" => To::South,
            "e" => To::East,
            "w" => To::West,
            "ne" => To::NorthEast,
            "nw" => To::NorthWest,
            "se" => To::SouthEast,
            _ => To::SouthWest,
        };
        hand_over_pointer(&ui, "resize", |w| w.drag_resize_window(to));
    });

    let weak = ui.as_weak();
    chrome.on_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });

    // Every close (the Close button, Alt+F4, the taskbar) arrives here, and with unapplied changes
    // in Options the window stays and asks first. "Discard and close" discards and closes again.
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        let Some(ui) = weak.upgrade() else {
            return CloseRequestResponse::HideWindow;
        };
        let changes = ui.global::<Prefs>().get_has_changes();
        let task = close_task(&tasks(), stopping_task());
        match close_action(ui.get_stage(), ui.get_launcher_view(), changes, task) {
            CloseAction::Close => CloseRequestResponse::HideWindow,
            CloseAction::AskFirst => {
                ui.set_options_prompt(CLOSE_PROMPT);
                CloseRequestResponse::KeepWindowShown
            }
            CloseAction::AskTask => {
                ui.set_close_task(task);
                CloseRequestResponse::KeepWindowShown
            }
        }
    });

    // Close in the running task question: the resumable tasks stop where the next launcher
    // resumes them, without a second question.
    let weak = ui.as_weak();
    ui.on_close_anyway(move || {
        stop_tasks();
        log::info("Window", "Closing while a task runs");
        if let Some(ui) = weak.upgrade() {
            let _ = ui.hide();
        }
        let _ = slint::quit_event_loop();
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
/// which runs until the mouse button is released, and the winit event loop (and with it Slint's timers,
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
            // The drag ends once the move loop has returned to the event loop.
            if let Some(weak) = WINDOW.with(|window| window.borrow_mut().take()) {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        super::drag_ended(&ui);
                    }
                });
            }
            return;
        };
        slint::platform::update_timers_and_animations();
        ui.window().request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Middle button autoscroll: still within a small circle around the press, then faster the
    /// farther the pointer moves, in its direction, up to a cap.
    #[test]
    fn autoscroll_speeds_up_with_the_distance_from_the_press() {
        assert_eq!(autoscroll_step(0.0), 0.0);
        assert_eq!(autoscroll_step(AUTOSCROLL_DEAD_ZONE), 0.0);
        assert_eq!(autoscroll_step(-AUTOSCROLL_DEAD_ZONE), 0.0);
        let near = autoscroll_step(40.0);
        let far = autoscroll_step(160.0);
        assert!(0.0 < near && near < far, "{near} {far}");
        assert_eq!(autoscroll_step(-160.0), -far, "up scrolls up as fast");
        assert_eq!(autoscroll_step(10_000.0), AUTOSCROLL_MAX_STEP);
        assert_eq!(autoscroll_step(-10_000.0), -AUTOSCROLL_MAX_STEP);
    }

    #[test]
    fn the_window_is_1024_by_576_times_the_system_scale_wherever_that_fits() {
        let pixels = |system: f64, screen: (f64, f64)| {
            let size = design_pixels(ui_scale(system, screen));
            (size.width, size.height)
        };
        // Full HD, 1280 x 720, a 1366 x 768 laptop and a portrait screen 1080 px wide at 100%.
        for screen in [
            (1920.0, 1080.0),
            (1280.0, 720.0),
            (1366.0, 768.0),
            (1080.0, 1920.0),
        ] {
            assert_eq!(pixels(1.0, screen), (1024, 576), "{screen:?}");
        }
        // The system's own factor scales it: 4K at 150% and at 200%.
        assert_eq!(pixels(1.5, (3840.0, 2160.0)), (1536, 864));
        assert_eq!(pixels(2.0, (3840.0, 2160.0)), (2048, 1152));
        // 125% on full HD.
        assert_eq!(pixels(1.25, (1920.0, 1080.0)), (1280, 720));
    }

    #[test]
    fn a_screen_too_small_for_it_shrinks_the_window_to_fit() {
        // A 1366 x 768 laptop at 125% would need 1280 x 720, which leaves no room for the taskbar.
        let laptop = ui_scale(1.25, (1366.0, 768.0));
        assert!(laptop < 1.25 && 576.0 * laptop <= 768.0 * 0.88, "{laptop}");
        // A 1024 x 600 netbook and an 800 x 600 screen at 100%.
        let netbook = ui_scale(1.0, (1024.0, 600.0));
        assert!(
            netbook < 1.0 && 576.0 * netbook <= 600.0 * 0.88,
            "{netbook}"
        );
        let small = ui_scale(1.0, (800.0, 600.0));
        assert!(small < 1.0 && 1024.0 * small <= 800.0, "{small}");
        // Never below half the system's factor.
        assert_eq!(ui_scale(1.0, (320.0, 240.0)), 0.5);
    }

    #[test]
    fn each_screen_gets_the_factor_that_suits_it() {
        // 100% on full HD and 200% on 4K draw the window at 1 and 2, the same logical size.
        let (full_hd, uhd) = (
            ui_scale(1.0, (1920.0, 1080.0)),
            ui_scale(2.0, (3840.0, 2160.0)),
        );
        assert!((full_hd - 1.0).abs() < 1e-9 && (uhd - 2.0).abs() < 1e-9);
        assert!(needs_rescale(full_hd, uhd));
        // The same screen again changes nothing, and a small difference is not worth a redraw.
        assert!(!needs_rescale(full_hd, ui_scale(1.0, (1920.0, 1080.0))));
        assert!(!needs_rescale(1.2, 1.205));
        // A screen too small for the window draws below what the others want.
        assert!(needs_rescale(full_hd, ui_scale(1.0, (1024.0, 600.0))));
    }

    /// A landscape full HD screen and a portrait one at its right, both at 100%.
    const LANDSCAPE: Screen = Screen {
        origin: (0, 0),
        size: (1920, 1080),
        scale: 1.0,
    };
    const PORTRAIT: Screen = Screen {
        origin: (1920, -420),
        size: (1080, 1920),
        scale: 1.0,
    };
    /// A 4K screen at 150% at the left.
    const UHD: Screen = Screen {
        origin: (-3840, 0),
        size: (3840, 2160),
        scale: 1.5,
    };

    #[test]
    fn a_drag_between_screens_of_the_same_scaling_fits_the_window_on_the_drop() {
        let mut follower = Follower::default();
        let start = follower.opened(LANDSCAPE).unwrap();
        assert!((start.factor - 1.0).abs() < 1e-9);
        follower.begin_drag();
        // Windows reports moves all along the drag, over both screens: the window keeps its size
        // and its place under the cursor.
        for screen in [LANDSCAPE, PORTRAIT, LANDSCAPE, PORTRAIT] {
            assert_eq!(follower.moved(screen), None);
        }
        // Dropped on the portrait screen: fitted to it, and kept inside that same screen.
        let drop = follower.end_drag(start.factor, PORTRAIT).unwrap();
        assert_eq!(drop.factor, PORTRAIT.fit());
        assert!(1024.0 * drop.factor <= 1080.0, "{}", drop.factor);
        assert_eq!(drop.into, Some(PORTRAIT));
        // The move that keeps it inside changes nothing more.
        assert_eq!(follower.moved(PORTRAIT), None);
        // Back to the landscape screen: fitted to it again.
        follower.begin_drag();
        assert_eq!(follower.moved(LANDSCAPE), None);
        let back = follower.end_drag(drop.factor, LANDSCAPE).unwrap();
        assert!((back.factor - 1.0).abs() < 1e-9);
        assert_eq!(back.into, Some(LANDSCAPE));
    }

    #[test]
    fn a_scale_change_mid_drag_keeps_the_proportions_until_the_drop() {
        let mut follower = Follower::default();
        let start = follower.opened(LANDSCAPE).unwrap().factor;
        follower.begin_drag();
        // Over the 150% screen and back again: the size Windows suggests, nothing moved.
        let over = follower.scale_changed(start, 1.5, Some(UHD)).unwrap();
        assert_eq!((over.factor, over.into), (start * 1.5, None));
        let back = follower
            .scale_changed(over.factor, 1.0, Some(LANDSCAPE))
            .unwrap();
        assert!((back.factor - start).abs() < 1e-9 && back.into.is_none());
        let over = follower.scale_changed(back.factor, 1.5, Some(UHD)).unwrap();
        // Dropped there: the 4K factor, inside the 4K screen.
        let drop = follower.end_drag(over.factor, UHD).unwrap();
        assert_eq!((drop.factor, drop.into), (UHD.fit(), Some(UHD)));
    }

    #[test]
    fn a_drop_on_the_screen_it_started_on_changes_nothing() {
        let mut follower = Follower::default();
        let start = follower.opened(LANDSCAPE).unwrap().factor;
        follower.begin_drag();
        assert_eq!(follower.moved(PORTRAIT), None);
        assert_eq!(follower.end_drag(start, LANDSCAPE), None);
    }

    #[test]
    fn a_move_or_scale_change_outside_a_drag_fits_the_window_at_once() {
        let mut follower = Follower::default();
        follower.opened(LANDSCAPE);
        // Win+Shift+Arrow onto the portrait screen.
        let moved = follower.moved(PORTRAIT).unwrap();
        assert_eq!((moved.factor, moved.into), (PORTRAIT.fit(), Some(PORTRAIT)));
        // Then onto the 4K screen, which reports its scale before the move.
        let scaled = follower
            .scale_changed(moved.factor, 1.5, Some(Screen { scale: 1.0, ..UHD }))
            .unwrap();
        assert_eq!((scaled.factor, scaled.into), (UHD.fit(), Some(UHD)));
        assert_eq!(follower.moved(UHD), None);
    }

    #[test]
    fn a_minimised_window_follows_no_screen_until_it_is_restored() {
        // Minimised, Windows parks the window off every screen in a placeholder size: no factor
        // is dispatched then, whatever screen the parked position falls on.
        assert!(!follows_screens(false, true));
        assert!(!follows_screens(true, false));
        assert!(follows_screens(false, false));
        // The Follower saw nothing while minimised, so the restore onto the 4K screen fits it.
        let mut follower = Follower::default();
        follower.opened(LANDSCAPE);
        let restored = follower.moved(UHD).unwrap();
        assert_eq!((restored.factor, restored.into), (UHD.fit(), Some(UHD)));
        // A restore onto the screen it was fitted to draws nothing again.
        assert_eq!(follower.moved(UHD), None);
    }

    #[test]
    fn the_window_is_placed_inside_the_screen_it_was_fitted_to() {
        // Inside already: it stays.
        assert_eq!(place((100, 100), (1344, 840), &LANDSCAPE), (100, 100));
        // Dropped reaching past the portrait screen's right and bottom edges.
        assert_eq!(
            place((2500, 1200), (1000, 625), &PORTRAIT),
            (3000 - 1000, 1500 - 625)
        );
        // Dropped half on the landscape screen: pulled onto the portrait one.
        assert_eq!(place((1500, 0), (1000, 625), &PORTRAIT), (1920, 0));
        // Larger than the screen: its top left corner.
        assert_eq!(place((-3000, 500), (4000, 3000), &UHD), (-3840, 0));
    }

    #[test]
    fn the_decoration_moves_only_in_front_with_no_game_and_animations_on() {
        assert!(clock_runs(true, false, false, false));
        assert!(
            !clock_runs(false, false, false, false),
            "behind another window"
        );
        assert!(!clock_runs(true, true, false, false), "minimised");
        assert!(!clock_runs(true, false, true, false), "a game runs");
        assert!(!clock_runs(true, false, false, true), "reduced motion");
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
        assert_eq!(close_action(4, 1, true, 0), CloseAction::AskFirst);
        // Options without changes, the home with a stale flag, and the setup stages close.
        assert_eq!(close_action(4, 1, false, 0), CloseAction::Close);
        assert_eq!(close_action(4, 0, true, 0), CloseAction::Close);
        // The Ready stage (3) has no Options view.
        assert_eq!(close_action(3, 1, true, 0), CloseAction::Close);
        assert_eq!(close_action(0, 1, true, 0), CloseAction::Close);
        assert_eq!(close_action(2, 0, false, 0), CloseAction::Close);
    }

    /// A running task asks first on every page, after the unapplied Options question.
    #[test]
    fn a_running_task_asks_before_closing() {
        assert_eq!(
            close_action(4, 0, false, CLOSE_TASK_DOWNLOAD),
            CloseAction::AskTask
        );
        assert_eq!(
            close_action(4, 1, false, CLOSE_TASK_MOVE),
            CloseAction::AskTask
        );
        assert_eq!(
            close_action(4, 1, true, CLOSE_TASK_DOWNLOAD),
            CloseAction::AskFirst
        );
    }

    /// The question names the running task, a download before a folder move.
    #[test]
    fn the_close_question_names_the_running_task() {
        use genonline_launcher::{game::detect::Game, game::resume::Task};
        let install = Task::ClientInstall {
            game: Game::ZeroHour,
        };
        let folder_move = Task::ClientFolderMove {
            folder: r"D:\genonline".to_owned(),
            game: None,
        };
        assert_eq!(close_task(&[], false), 0);
        assert_eq!(
            close_task(std::slice::from_ref(&install), false),
            CLOSE_TASK_DOWNLOAD
        );
        assert_eq!(
            close_task(std::slice::from_ref(&folder_move), false),
            CLOSE_TASK_MOVE
        );
        assert_eq!(
            close_task(&[folder_move.clone(), install.clone()], false),
            CLOSE_TASK_DOWNLOAD
        );
        // A legacy update or repair, a runtime install or the setup install does not resume, so
        // the question says it stops, also when a resumable task runs beside it.
        assert_eq!(close_task(&[], true), CLOSE_TASK_STOPS);
        assert_eq!(close_task(&[folder_move, install], true), CLOSE_TASK_STOPS);
        assert_eq!(
            close_action(4, 0, false, CLOSE_TASK_STOPS),
            CloseAction::AskTask
        );
    }
}
