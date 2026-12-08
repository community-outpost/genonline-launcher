//! The renderer selection, the first-frame guard and the FPS counter.

use super::window_ui;
use genonline_launcher::{
    game::paths::AppPaths, launcher::single_instance, platform::log,
    settings::json::LauncherSettingsFile, ui::*,
};
use slint::{ComponentHandle, Timer};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

/// Environment variable that forces a renderer (`femtovg-wgpu` or `software`) for troubleshooting.
pub(super) const RENDERER_ENV: &str = "GENONLINE_LAUNCHER_RENDERER";

/// Environment variable that logs the average frame rate every two seconds when set to `1`.
pub(super) const FPS_ENV: &str = "GENONLINE_LAUNCHER_FPS";

/// How long the first frame may take after the window is shown before the GPU renderer is given up.
pub(super) const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether the GPU renderer has to be given up because it presented no frame in time.
pub(super) fn first_frame_overdue(since_shown: Duration, frame_seen: bool) -> bool {
    !frame_seen && since_shown >= FIRST_FRAME_TIMEOUT
}

/// The renderers to try, in order. Before Windows 10 there is no Direct3D 12, so wgpu falls to
/// OpenGL, which can start and then never present a frame (seen on Windows 7): the window keeps
/// its first frame and nothing animates. Those systems use software unless the GPU is forced.
/// `prefer_software` is the saved choice or a remembered GPU failure, and the environment wins over it.
pub(super) fn renderer_candidates(
    forced: Option<&str>,
    windows_10: bool,
    prefer_software: bool,
) -> &'static [&'static str] {
    match forced {
        Some("software") => &["software"],
        Some("femtovg-wgpu") => &["femtovg-wgpu", "software"],
        _ if !windows_10 || prefer_software => &["software"],
        _ => &["femtovg-wgpu", "software"],
    }
}

/// The start marker while the launcher is still starting up: dropping it deletes the file, so a
/// startup that fails or returns early leaves no marker. Only a process that dies keeps it.
pub(crate) struct StartMarker(std::path::PathBuf);

impl StartMarker {
    /// Hands the marker over to the first frame (and the watchdog), which delete it.
    pub(crate) fn disarm(self) {
        std::mem::forget(self);
    }
}

impl Drop for StartMarker {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Picks the first renderer that initialises: FemtoVG on wgpu first, software last. Returns the
/// name of the renderer that is active and, when its first frame is guarded, the start marker
/// written for it. A marker left by a start that never presented switches to software
/// and is remembered, like the software setting.
pub(crate) fn select_renderer(paths: &AppPaths) -> (&'static str, Option<StartMarker>) {
    let forced = std::env::var(RENDERER_ENV).ok().map(|v| v.to_lowercase());
    let windows_10 = !cfg!(windows)
        || genonline_launcher::platform::system::windows_version().at_least_windows_10();
    let marker = paths.renderer_start_marker();
    let crashed = forced.is_none() && marker.exists();
    if crashed {
        log::warning(
            "Renderer",
            "The last GPU renderer start never presented a frame: using the software renderer",
        );
        let _ = std::fs::remove_file(&marker);
        remember_software(paths);
    }
    let setting = forced.is_none()
        && LauncherSettingsFile::load_or_create(&paths.launcher_json())
            .is_ok_and(|file| file.software_rendering);
    let candidates = renderer_candidates(forced.as_deref(), windows_10, setting || crashed);
    if !windows_10 && forced.is_none() {
        log::info(
            "Renderer",
            "Windows older than 10: using the software renderer",
        );
    } else if setting {
        log::info(
            "Renderer",
            "Software rendering is switched on: using the software renderer",
        );
    }
    for name in candidates {
        match slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name((*name).into())
            .with_winit_window_attributes_hook(window_ui::window_attributes)
            .select()
        {
            Ok(()) => {
                log::info("Renderer", &format!("Using the {name} renderer"));
                let guarded = forced.is_none() && *name != "software";
                if !guarded {
                    return (name, None);
                }
                if let Err(error) = std::fs::write(&marker, b"") {
                    log::warning(
                        "Renderer",
                        &format!("Could not write the start marker: {error}"),
                    );
                }
                return (name, Some(StartMarker(marker)));
            }
            Err(error) => log::warning(
                "Renderer",
                &format!("The {name} renderer is unavailable: {error}"),
            ),
        }
    }
    // Reached only when even software failed. App::new reports the real error.
    ("software", None)
}

/// Saves the software choice, so the next starts do not try the GPU again.
pub(crate) fn remember_software(paths: &AppPaths) {
    if let Err(error) = LauncherSettingsFile::save_software_rendering(&paths.launcher_json(), true)
    {
        log::error(
            "Renderer",
            "Could not remember the software renderer",
            &error,
        );
    }
}

pub(crate) fn relaunch_with_software(error: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // The new process is the launcher of this data root now (`single_instance`).
    single_instance::release();
    std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(RENDERER_ENV, "software")
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("{error}; could not restart on software: {e}"))
}

/// Counts frames and logs the average rate every two seconds, with the longest frame interval
/// and how many intervals exceeded 1.5x the average (a dropped frame at any refresh rate).
pub(super) struct FpsMeter {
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

/// Watches the presented frames. With `guard` (a GPU renderer start under the crash guard) the
/// first frame deletes the start marker, and the returned watchdog restarts the launcher on
/// software when none comes in time. It starts just before the event loop runs, so the startup
/// work does not count.
/// Opt-in (`GENONLINE_LAUNCHER_FPS=1`): logs the frame rate every two seconds. Counts presented
/// frames where the renderer reports them (wgpu). The software renderer does not, so it falls back
/// to the animation clock, which keeps the event loop busy: CPU use measured with that fallback is
/// inflated.
pub(crate) fn install_frame_observer(
    ui: &App,
    paths: &AppPaths,
    guard: Option<&StartMarker>,
) -> Option<Watchdog> {
    let fps = std::env::var(FPS_ENV).as_deref() == Ok("1");
    if !fps && guard.is_none() {
        return None;
    }
    let reported = Arc::new(AtomicBool::new(false));
    let seen = reported.clone();
    let marker = guard.map(|_| paths.renderer_start_marker());
    let mut presented = fps.then(|| FpsMeter::new("presented frames"));
    let notifier = ui.window().set_rendering_notifier(move |state, _| {
        if matches!(state, slint::RenderingState::AfterRendering) {
            if !seen.swap(true, Ordering::Relaxed)
                && let Some(marker) = &marker
            {
                let _ = std::fs::remove_file(marker);
            }
            if let Some(meter) = presented.as_mut() {
                meter.frame();
            }
        }
    });
    if notifier.is_err() {
        log::info(
            "Renderer",
            "No rendering notifier: counting the animation clock",
        );
    }
    let watchdog = (guard.is_some() && notifier.is_ok()).then(|| Watchdog {
        paths: paths.clone(),
        frame_seen: reported.clone(),
    });
    if guard.is_some() && notifier.is_err() {
        let _ = std::fs::remove_file(paths.renderer_start_marker());
    }
    if !fps {
        return watchdog;
    }
    // Fall back to the animation clock only when no frame was reported shortly after start.
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_secs(1), move || {
        let Some(ui) = weak.upgrade() else { return };
        if !reported.load(Ordering::Relaxed) {
            let mut meter = FpsMeter::new("animation clock");
            ui.set_fps_probe(true);
            ui.on_frame(move || meter.frame());
        }
    });
    watchdog
}

/// Restarts the launcher on software when no frame is presented in time. It runs on a thread,
/// because a hung GPU stalls the event loop and its timers.
pub(crate) struct Watchdog {
    paths: AppPaths,
    frame_seen: Arc<AtomicBool>,
}

impl Watchdog {
    pub(crate) fn start(self) {
        let Self { paths, frame_seen } = self;
        let shown = std::time::Instant::now();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let seen = frame_seen.load(Ordering::Relaxed);
                if seen {
                    return;
                }
                if first_frame_overdue(shown.elapsed(), seen) {
                    break;
                }
            }
            log::warning(
                "Renderer",
                "No frame was presented in time: restarting on software",
            );
            let _ = std::fs::remove_file(paths.renderer_start_marker());
            remember_software(&paths);
            match relaunch_with_software("no frame was presented") {
                // The event loop may be hung, so it cannot be asked to quit.
                Ok(()) => std::process::exit(0),
                Err(error) => log::warning("Renderer", &error),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_before_10_renders_in_software_unless_the_gpu_is_forced() {
        assert_eq!(renderer_candidates(None, false, false), ["software"]);
        assert_eq!(
            renderer_candidates(Some("femtovg-wgpu"), false, false),
            ["femtovg-wgpu", "software"]
        );
        // Windows 10 and later keep trying the GPU first. Software stays forceable everywhere.
        assert_eq!(
            renderer_candidates(None, true, false),
            ["femtovg-wgpu", "software"]
        );
        assert_eq!(
            renderer_candidates(Some("software"), true, false),
            ["software"]
        );
        assert_eq!(
            renderer_candidates(Some("software"), false, false),
            ["software"]
        );
    }

    #[test]
    fn the_saved_choice_or_a_failed_start_selects_software_but_the_environment_wins() {
        assert_eq!(renderer_candidates(None, true, true), ["software"]);
        assert_eq!(
            renderer_candidates(Some("femtovg-wgpu"), true, true),
            ["femtovg-wgpu", "software"]
        );
        assert_eq!(
            renderer_candidates(Some("software"), true, true),
            ["software"]
        );
    }

    #[test]
    fn the_first_frame_is_overdue_only_after_the_timeout_without_a_frame() {
        let late = FIRST_FRAME_TIMEOUT;
        let early = FIRST_FRAME_TIMEOUT - Duration::from_millis(1);
        assert!(!first_frame_overdue(early, false));
        assert!(first_frame_overdue(late, false));
        assert!(first_frame_overdue(late * 10, false));
        assert!(!first_frame_overdue(late * 10, true));
        assert!(!first_frame_overdue(Duration::ZERO, true));
    }
}
