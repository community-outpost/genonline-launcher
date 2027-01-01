//! The software renderer selection and the FPS counter.

use super::window_ui;
use genonline_launcher::{
    platform::{desktop_entry::APP_ID, log},
    ui::*,
};
use std::time::Duration;

/// Environment variable that logs the average frame rate every two seconds when set to `1`.
const FPS_ENV: &str = "GENONLINE_LAUNCHER_FPS";

/// Selects Slint's winit backend with its software renderer, and sets the app id that a Linux
/// desktop knows the window by.
pub(crate) fn select_software_renderer() -> Result<(), String> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(window_ui::window_attributes)
        .select()
        .and_then(|()| slint::set_xdg_app_id(APP_ID))
        .map_err(|e| e.to_string())
}

/// Counts frames and logs the average rate every two seconds, with the longest frame interval
/// and how many intervals exceeded 1.5x the average (a dropped frame at any refresh rate).
struct FpsMeter {
    since: std::time::Instant,
    last: std::time::Instant,
    intervals: Vec<Duration>,
    source: &'static str,
}

impl FpsMeter {
    fn new(source: &'static str) -> Self {
        let now = std::time::Instant::now();
        Self {
            since: now,
            last: now,
            intervals: Vec::new(),
            source,
        }
    }

    fn frame(&mut self) {
        let now = std::time::Instant::now();
        self.intervals.push(now - self.last);
        self.last = now;
        let elapsed = now - self.since;
        if elapsed >= Duration::from_secs(2) {
            let frames = self.intervals.len() as u32;
            let average = elapsed / frames;
            let longest = self.intervals.iter().max().copied().unwrap_or_default();
            let dropped = self
                .intervals
                .iter()
                .filter(|interval| **interval * 2 > average * 3)
                .count();
            log::info(
                "Renderer",
                &format!(
                    "{:.1} fps, longest frame {:.1} ms, {dropped} over 1.5x average ({})",
                    f64::from(frames) / elapsed.as_secs_f64(),
                    longest.as_secs_f64() * 1000.0,
                    self.source
                ),
            );
            self.since = now;
            self.intervals.clear();
        }
    }
}

/// Opt-in (`GENONLINE_LAUNCHER_FPS=1`): logs the frame rate every two seconds. The software
/// renderer reports no presented frames, so this counts the animation clock, which keeps the event
/// loop busy: CPU use measured with it is inflated.
pub(crate) fn install_fps_probe(ui: &App) {
    if std::env::var(FPS_ENV).as_deref() != Ok("1") {
        return;
    }
    let mut meter = FpsMeter::new("animation clock");
    ui.set_fps_probe(true);
    ui.on_frame(move || meter.frame());
}
