//! Every scroll bar of the launcher is checked at the smallest and a large window, left to right and
//! mirrored. The bar sits inside the end strip of its scroll area, 4 px from the area edge, and no
//! text or control of the area reaches into the 4 px gap before it.

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use genonline_launcher::ui::*;

const SIZES: [(f32, f32); 2] = [(1024., 576.), (1920., 1080.)];
const TOLERANCE: f32 = 0.6;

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

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn of(element: &ElementHandle) -> Self {
        let (at, size) = (element.absolute_position(), element.size());
        Self {
            x: at.x,
            y: at.y,
            w: size.width,
            h: size.height,
        }
    }

    fn contains(self, inner: Rect) -> bool {
        inner.x >= self.x - TOLERANCE
            && inner.x + inner.w <= self.x + self.w + TOLERANCE
            && inner.y >= self.y - TOLERANCE
            && inner.y + inner.h <= self.y + self.h + TOLERANCE
    }

    fn overlaps(self, other: Rect) -> bool {
        let w = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let h = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        w > TOLERANCE && h > TOLERANCE
    }
}

fn one(app: &App, id: &str) -> Option<ElementHandle> {
    ElementQuery::from_root(app).match_id(id).find_first()
}

/// Returns the problems found on the bar of the scroll area `area_id`, whose bar reaches `reach`
/// (end, top) past it: the Options bar runs along the window edge, past the page padding and title.
/// A large window may leave nothing to scroll, but the smallest one always overflows.
fn check(
    app: &App,
    name: &str,
    area_id: &str,
    reach: (f32, f32),
    rtl: bool,
    width: f32,
) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(area) = one(app, area_id).map(|e| Rect::of(&e)) else {
        return vec![format!("{name}: no {area_id}")];
    };
    let area = Rect {
        x: if rtl { area.x - reach.0 } else { area.x },
        y: area.y - reach.1,
        w: area.w + reach.0,
        h: area.h + reach.1,
    };
    let bars: Vec<Rect> = ElementQuery::from_root(app)
        .match_id("ScrollBar::track")
        .find_all()
        .iter()
        .map(Rect::of)
        .filter(|bar| bar.overlaps(area))
        .collect();
    if bars.is_empty() && width > 1024. {
        return Vec::new();
    }
    let [bar] = bars[..] else {
        return vec![format!("{name}: {} bars over the area", bars.len())];
    };
    if !area.contains(bar) {
        problems.push(format!("{name}: the bar {bar:?} leaves its area {area:?}"));
    }
    if (bar.w - 10.).abs() > TOLERANCE {
        problems.push(format!("{name}: the bar is {} px wide", bar.w));
    }
    let gap = if rtl {
        bar.x - area.x
    } else {
        area.x + area.w - bar.x - bar.w
    };
    // The 10 px bar centres under the 18 px arrows at the outer edge of its strip, 4 px in
    // (ui/components/scrollbar.slint).
    if (gap - 4.).abs() > TOLERANCE || bar.y < area.y + 4. - TOLERANCE {
        problems.push(format!(
            "{name}: the bar {bar:?} is not 4 px inside {area:?}"
        ));
    }
    if bar.x < 0. || bar.x + bar.w > width {
        problems.push(format!("{name}: the bar {bar:?} leaves the window"));
    }
    // The bar and the 12 px gap before the content.
    let strip = Rect {
        x: if rtl { bar.x } else { bar.x - 12. },
        y: bar.y,
        w: bar.w + 12.,
        h: bar.h,
    };
    for element in ElementQuery::from_root(app).find_all() {
        let is_content = element.type_name().as_deref() == Some("Text")
            || element
                .accessible_role()
                .is_some_and(|role| role != AccessibleRole::None);
        if !is_content || element.computed_opacity() < 0.01 {
            continue;
        }
        let rect = Rect::of(&element);
        if rect.contains(strip) || !area.contains(rect) {
            continue;
        }
        if rect.overlaps(strip) {
            let label = element.accessible_label().unwrap_or_default();
            problems.push(format!(
                "{name}: {label:?} {rect:?} is under the bar {bar:?}"
            ));
        }
    }
    problems
}

fn lines(count: usize) -> ModelRc<SharedString> {
    let lines: Vec<SharedString> = (0..count)
        .map(|n| format!("License line {n} with enough words to fill the width of the box").into())
        .collect();
    ModelRc::new(VecModel::from(lines))
}

fn rows(count: usize) -> ModelRc<LibraryRow> {
    let rows: Vec<LibraryRow> = (0..count)
        .map(|n| LibraryRow {
            title: format!("Replay {n}").into(),
            detail: "Alice, Bob".into(),
            is_replay: true,
            can_play: true,
            needs_download: false,
            ..Default::default()
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

/// Setup's Ready list with a note on every line, which overflows the design size with an error.
fn ready_lines() -> ModelRc<ReadyRow> {
    let lines: Vec<ReadyRow> = (0..7)
        .map(|n| ReadyRow {
            name: format!("Setup step {n}").into(),
            note: "A note under the step".into(),
            admin: n < 3,
            ..Default::default()
        })
        .collect();
    ModelRc::new(VecModel::from(lines))
}

#[test]
fn every_scroll_bar_sits_inside_its_area_and_clear_of_its_content() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.global::<Theme>().set_reduce_motion(true);
    let library = app.global::<Library>();
    library.set_replays(rows(40));
    library.set_replays_state(2);
    app.global::<About>().set_lines(lines(400));
    app.set_agreement_text(genonline_launcher::launcher::app_state::agreement_text().into());
    let mut problems = Vec::new();
    let mut checked = 0;
    for (width, height) in SIZES {
        for rtl in [false, true] {
            app.global::<Locale>().set_rtl(rtl);
            app.window()
                .set_size(slint::LogicalSize::new(width, height));
            let mut look = |name: &str, area_id: &str, reach, setup: &dyn Fn(&App)| {
                setup(&app);
                slint::platform::update_timers_and_animations();
                checked += 1;
                let name = format!("{name} {width}x{height} rtl {rtl}");
                problems.extend(check(&app, &name, area_id, reach, rtl, width));
            };
            look("Options", "ScrollColumn::flick", (18., 54.), &|app| {
                app.global::<About>().set_viewing(-1);
                app.set_stage(4);
                app.set_launcher_view(1);
                app.set_options_tab(0);
            });
            look(
                "About license",
                "OptionsView::about-box",
                (0., 0.),
                &|app| {
                    app.set_options_tab(6);
                    // A tab change closes the viewer, so it opens after the change.
                    slint::platform::update_timers_and_animations();
                    app.global::<About>().set_viewing(0);
                },
            );
            // The bar reaches past the 32 px page margin to the window edge, and up from the list
            // at y 160 to the heading row at y 68.
            look(
                "Library",
                "LibraryView::list",
                (32. - 26., 160. - 68.),
                &|app| {
                    app.global::<About>().set_viewing(-1);
                    app.set_launcher_view(2);
                },
            );
            look("License Agreement", "TextBox::root", (0., 0.), &|app| {
                app.set_stage(8);
            });
            look("Ready", "InstallerScreen::ready-flick", (0., 0.), &|app| {
                app.set_ready_steps(ready_lines());
                app.set_error_message("The Generals folder must contain generals.exe.".into());
                app.set_stage(3);
            });
        }
    }
    app.global::<Locale>().set_rtl(false);
    assert_eq!(checked, 20);
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
