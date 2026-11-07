//! Renders every state of the launcher home (`tests/common/home_fixture.rs`) in English, German,
//! Russian and Arabic at the 960 x 600 design size (headless software renderer) and checks the
//! geometry of the texts: no message is elided or clipped, nothing leaves the window or its box,
//! the panel is on the start side (the end side in Arabic) and texts never overlap.
//!
//! "Not elided" has two halves. The messages of the home wrap (one-child layouts that take the
//! height they need) instead of eliding, so they cannot lose a word; a message longer than the
//! notice area scrolls, and the test scrolls to its end to check that the last line is reachable.
//! And no `.slint` file may use `overflow: elide` except for a value (a path, a name, a version),
//! which has to say so in a `// value` comment (`elide_is_only_used_for_values`).

use generals_online_prototype::{Language, text::HomeView};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::ComponentHandle;
use std::path::Path;

slint::include_modules!();

#[path = "common/home_fixture.rs"]
mod home_fixture;
use home_fixture::{HomeFixture, apply_home, home_states};

const WIDTH: f32 = 960.;
const HEIGHT: f32 = 600.;
const BAR: f32 = 96.;
const PANEL: f32 = 320.;
const GUTTER: f32 = 28.;
/// The game rail at the start edge; the hero and the play bar are laid out beside it.
const RAIL: f32 = 64.;
const TOLERANCE: f32 = 0.6;
const SANDBOX: &str = "Screenshot fixture \u{2014} no installation, profile or game files created.";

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

/// A box in window coordinates.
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

    fn right(self) -> f32 {
        self.x + self.w
    }

    fn bottom(self) -> f32 {
        self.y + self.h
    }

    fn within(self, outer: Rect) -> bool {
        self.x >= outer.x - TOLERANCE
            && self.right() <= outer.right() + TOLERANCE
            && self.y >= outer.y - TOLERANCE
            && self.bottom() <= outer.bottom() + TOLERANCE
    }

    fn overlaps(self, other: Rect) -> bool {
        let w = self.right().min(other.right()) - self.x.max(other.x);
        let h = self.bottom().min(other.bottom()) - self.y.max(other.y);
        w > 1. && h > 1.
    }
}

/// Every visible `Text` with its label (the text itself) and box.
fn texts(app: &App) -> Vec<(String, Rect)> {
    ElementQuery::from_root(app)
        .match_type_name("Text")
        .find_all()
        .into_iter()
        .filter(|e| e.computed_opacity() > 0.01)
        .filter_map(|e| {
            let label = e.accessible_label()?.to_string();
            (!label.is_empty()).then(|| (label, Rect::of(&e)))
        })
        .collect()
}

fn find(texts: &[(String, Rect)], label: &str) -> Vec<Rect> {
    texts
        .iter()
        .filter(|(l, _)| l == label)
        .map(|(_, r)| *r)
        .collect()
}

/// The texts with `label` that touch `region` (the same word can be on a button elsewhere).
fn find_in(texts: &[(String, Rect)], label: &str, region: Rect) -> Vec<Rect> {
    find(texts, label)
        .into_iter()
        .filter(|r| r.overlaps(region))
        .collect()
}

/// The buttons with `label` whose box is in `region`.
fn buttons_in(app: &App, label: &str, region: Rect) -> Vec<Rect> {
    ElementQuery::from_root(app)
        .match_accessible_role(AccessibleRole::Button)
        .find_all()
        .iter()
        .filter(|b| b.accessible_label().as_deref() == Some(label))
        .map(Rect::of)
        .filter(|r| r.overlaps(region))
        .collect()
}

/// Sets up the home for one state and language and returns what it should show.
fn show(app: &App, state: &HomeFixture, language: Language, sandbox: bool) -> HomeView {
    language.select_for_slint();
    app.global::<Theme>()
        .set_joined_script(language.joins_letters());
    app.global::<Locale>().set_rtl(language.is_rtl());
    app.window()
        .set_size(slint::LogicalSize::new(WIDTH, HEIGHT));
    app.set_stage(3);
    app.set_language(language.index());
    app.set_launcher_view(0);
    app.set_game_path(r"C:\Demo\Zero Hour (screenshot fixture)".into());
    app.set_storage_note(if sandbox { SANDBOX.into() } else { "".into() });
    let fixture = HomeFixture {
        language,
        ..state.clone()
    };
    let page = apply_home(app, &fixture);
    let view = fixture.view(&page);
    slint::platform::update_timers_and_animations();
    view
}

/// Checks one rendering; returns the problems found.
fn check(
    app: &App,
    view: &HomeView,
    tab_bar: bool,
    language: Language,
    sandbox: bool,
) -> Vec<String> {
    let rtl = language.is_rtl();
    let mut problems = Vec::new();
    let mut fail = |what: String| problems.push(what);
    let all = texts(app);
    let window = Rect {
        x: 0.,
        y: 0.,
        w: WIDTH,
        h: HEIGHT,
    };
    let hero_y = 32. + if tab_bar { 40. } else { 0. };
    let hero_bottom = HEIGHT - BAR;
    // The content column beside the rail (the rail is at the start edge).
    let (content_x, content_w) = (if rtl { 0. } else { RAIL }, WIDTH - RAIL);
    // Full height at the start edge; under the title bar in a right-to-left language.
    let rail = Rect {
        x: if rtl { WIDTH - RAIL } else { 0. },
        y: if rtl { 32. } else { 0. },
        w: RAIL,
        h: if rtl { HEIGHT - 32. } else { HEIGHT },
    };
    // The panel is on the start side, the radar on the other.
    let panel = Rect {
        x: if rtl {
            content_x + content_w - PANEL
        } else {
            content_x
        },
        y: hero_y,
        w: PANEL,
        h: hero_bottom - hero_y,
    };
    let radar_side = Rect {
        x: if rtl { content_x } else { content_x + PANEL },
        y: hero_y,
        w: content_w - PANEL,
        h: hero_bottom - hero_y,
    };
    let inner = Rect {
        x: if rtl { panel.x + 24. } else { panel.x + GUTTER },
        y: hero_y,
        w: PANEL - GUTTER - 24.,
        h: hero_bottom - hero_y,
    };
    let bar = Rect {
        x: content_x,
        y: hero_bottom,
        w: content_w,
        h: BAR,
    };

    let in_notice = |label: &str| {
        view.notice
            .as_ref()
            .is_some_and(|n| label == n.title || label == n.body)
    };
    for (label, rect) in &all {
        if !in_notice(label) && !rect.within(window) {
            fail(format!("{label:?} leaves the window: {rect:?}"));
        }
    }

    // Play bar: the update state in the end column, the client in the start column.
    let side = (content_w - 2. * GUTTER - 2. * 24. - 260.) / 2.;
    let end_column = Rect {
        x: if rtl {
            content_x + GUTTER
        } else {
            content_x + content_w - GUTTER - side
        },
        y: bar.y,
        w: side,
        h: BAR,
    };
    let start_column = Rect {
        x: if rtl {
            content_x + content_w - GUTTER - 220.
        } else {
            content_x + GUTTER
        },
        y: bar.y,
        w: 220.,
        h: BAR,
    };
    let mut end_texts: Vec<(String, Rect)> = Vec::new();
    for label in [&view.bar_title, &view.bar_detail] {
        if label.is_empty() {
            continue;
        }
        match find_in(&all, label, end_column).as_slice() {
            [rect] => end_texts.push((label.clone(), *rect)),
            other => fail(format!(
                "the bar text {label:?} is shown {} times",
                other.len()
            )),
        }
    }
    if view.bar_detail.is_empty() && !view.secondary.is_empty() {
        match buttons_in(app, &view.secondary, bar).as_slice() {
            [rect] => end_texts.push((view.secondary.clone(), *rect)),
            other => fail(format!(
                "the secondary action {:?} is shown {} times in the bar",
                view.secondary,
                other.len()
            )),
        }
    }
    for (label, rect) in &end_texts {
        if !rect.within(end_column) {
            fail(format!(
                "the bar text {label:?} is outside the end column: {rect:?} {end_column:?}"
            ));
        }
    }
    for (i, (a, ra)) in end_texts.iter().enumerate() {
        for (b, rb) in &end_texts[i + 1..] {
            if ra.overlaps(*rb) {
                fail(format!("{a:?} overlaps {b:?} in the bar"));
            }
        }
    }
    // The rest of the bar is the client picker and the primary button (centred, uppercase).
    for (label, rect) in &all {
        if rect.within(rail) {
            continue;
        }
        let in_bar = rect.y >= hero_bottom;
        let mine = end_texts.iter().any(|(l, _)| l == label);
        let button = *label == view.primary || *label == view.primary.to_uppercase();
        if in_bar && !mine && !button && !rect.within(start_column) {
            fail(format!(
                "{label:?} leaves the client box: {rect:?} {start_column:?}"
            ));
        }
    }

    // The status list: three rows in the panel, each text inside its row.
    let rows: Vec<Rect> = ElementQuery::from_root(app)
        .match_accessible_role(AccessibleRole::Button)
        .find_all()
        .iter()
        .map(Rect::of)
        .filter(|r| {
            r.h >= 29.5 && (r.w - (PANEL - GUTTER - 24. + 16.)).abs() < 0.5 && r.within(panel)
        })
        .collect();
    if rows.len() != 3 {
        fail(format!("expected 3 status rows, found {}", rows.len()));
    }
    for row in &rows {
        let inside: Vec<&(String, Rect)> = all
            .iter()
            .filter(|(_, r)| {
                r.y >= row.y - 1. && r.bottom() <= row.bottom() + 1. && r.x >= row.x - 20.
            })
            .filter(|(_, r)| !r.within(rail) && (r.overlaps(*row) || r.right() > row.right()))
            .collect();
        if inside.len() != 2 {
            fail(format!(
                "a status row has {} texts: {inside:?}",
                inside.len()
            ));
        }
        for (label, rect) in &inside {
            if !rect.within(*row) {
                fail(format!(
                    "{label:?} sticks out of its status row: {rect:?} {row:?}"
                ));
            }
        }
        if let [(_, a), (_, b)] = inside.as_slice()
            && a.overlaps(*b)
        {
            fail(format!("the texts of a status row overlap: {a:?} {b:?}"));
        }
    }
    let rows_bottom = rows.iter().map(|r| r.bottom()).fold(0., f32::max);

    // The sandbox's data folder: at the very bottom, wrapping inside the panel.
    let sandbox_rect = find(&all, SANDBOX).first().copied();
    match (sandbox, sandbox_rect) {
        (true, Some(rect)) => {
            if !rect.within(inner) || (rect.bottom() - (hero_bottom - 14.)).abs() > TOLERANCE {
                fail(format!("the sandbox note is misplaced: {rect:?} {inner:?}"));
            }
        }
        (true, None) => fail("the sandbox note is missing".into()),
        (false, Some(_)) => fail("the sandbox note is shown without a data folder".into()),
        (false, None) => {}
    }

    // The notice area: inside the panel, below the rows, above the sandbox note. A message longer
    // than the area scrolls: its end must be reachable.
    let notice_top = rows_bottom + 14.;
    let notice_bottom = sandbox_rect.map_or(hero_bottom - 14., |r| r.y - 10.);
    let area = Rect {
        x: inner.x,
        y: notice_top,
        w: inner.w,
        h: (notice_bottom - notice_top).max(0.),
    };
    match &view.notice {
        None => {
            if let Some((label, rect)) = all.iter().find(|(_, r)| r.overlaps(area)) {
                fail(format!("{label:?} is in an empty notice area: {rect:?}"));
            }
        }
        Some(notice) => {
            let mut parts = vec![("title", &notice.title)];
            if !notice.body.is_empty() {
                parts.push(("body", &notice.body));
            }
            let notice_texts: Vec<(String, Rect)> = all
                .iter()
                .filter(|(_, r)| r.x >= inner.x - TOLERANCE && r.y >= rows_bottom + 4.)
                .cloned()
                .collect();
            for (name, label) in &parts {
                match find(&notice_texts, label).as_slice() {
                    [rect] => {
                        if rect.x < inner.x - TOLERANCE || rect.right() > inner.right() + TOLERANCE
                        {
                            fail(format!(
                                "the notice {name} leaves the content column: {rect:?} {inner:?}"
                            ));
                        }
                        if rect.h < 12. {
                            fail(format!("the notice {name} has no room: {rect:?}"));
                        }
                    }
                    other => fail(format!(
                        "the notice {name} {label:?} is shown {} times",
                        other.len()
                    )),
                }
            }
            if let Some(title) = find(&notice_texts, &notice.title).first()
                && (title.y < notice_top - TOLERANCE || title.y > notice_top + 8.)
            {
                fail(format!(
                    "the notice title does not start the area: {title:?}, area top {notice_top}"
                ));
            }
            let in_panel = Rect {
                x: inner.x,
                y: hero_y,
                w: inner.w,
                h: hero_bottom - hero_y,
            };
            // Scroll to the end: the last part of the notice must then be inside the area.
            if area.h > 20. {
                let scroll = |delta: f32| {
                    app.window()
                        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                            position: slint::LogicalPosition::new(
                                area.x + area.w / 2.,
                                area.y + area.h / 2.,
                            ),
                            delta_x: 0.,
                            delta_y: delta,
                        });
                    slint::platform::update_timers_and_animations();
                };
                scroll(-100_000.);
                let end = match &notice.action {
                    Some(action) => match buttons_in(app, &action.label, in_panel).as_slice() {
                        [button] => Some(*button),
                        other => {
                            fail(format!(
                                "the notice button {:?} is shown {} times after scrolling to the end",
                                action.label,
                                other.len()
                            ));
                            None
                        }
                    },
                    None if !notice.body.is_empty() => {
                        find(&texts(app), &notice.body).into_iter().last()
                    }
                    None => find(&texts(app), &notice.title).into_iter().last(),
                };
                match end {
                    Some(end) if end.bottom() <= notice_bottom + TOLERANCE => {}
                    None if notice.action.is_some() => {}
                    other => fail(format!(
                        "the end of the notice cannot be scrolled into view: {other:?}, area bottom {notice_bottom}"
                    )),
                }
                scroll(100_000.);
            }
        }
    }

    // Every text of the hero is in the panel or on the radar side, never across the seam; the rail's
    // game names stay in the rail.
    for (label, rect) in &all {
        if rect.within(rail) {
            continue;
        }
        let in_hero = rect.y >= hero_y && rect.bottom() <= hero_bottom + TOLERANCE;
        if in_hero && !rect.within(panel) && !rect.within(radar_side) {
            fail(format!(
                "{label:?} straddles the panel and the radar side: {rect:?}"
            ));
        }
    }
    problems
}

#[test]
fn every_home_state_fits_in_every_language() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    let mut problems = Vec::new();
    let mut renderings = 0;
    for (name, state) in home_states() {
        for language in Language::ALL {
            for sandbox in [false, true] {
                let view = show(&app, &state, language, sandbox);
                renderings += 1;
                for problem in check(&app, &view, state.patch_notes, language, sandbox) {
                    problems.push(format!(
                        "{name} / {} / sandbox note {sandbox}: {problem}",
                        language.code()
                    ));
                }
            }
        }
    }
    Language::English.select_for_slint();
    assert!(renderings >= 30 * 4 * 2, "{renderings}");
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

/// Every `overflow: elide` in the UI is for a value (a path, a name, a version, an option in a
/// fixed-width box) and says so in a `// value` comment on the same line or on one of the two
/// lines above it. A message must wrap (or scroll), never end in an ellipsis.
#[test]
fn elide_is_only_used_for_values() {
    fn visit(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                visit(&path, found);
            } else if path.extension().is_some_and(|e| e == "slint") {
                let text = std::fs::read_to_string(&path).unwrap();
                let lines: Vec<&str> = text.lines().collect();
                for (i, line) in lines.iter().enumerate() {
                    let code = line.split("//").next().unwrap_or_default();
                    if !code.contains("TextOverflow.elide") && !code.contains("overflow: elide") {
                        continue;
                    }
                    let marked = (i.saturating_sub(2)..=i).any(|j| lines[j].contains("// value"));
                    if !marked {
                        found.push(format!("{}:{}: {}", path.display(), i + 1, line.trim()));
                    }
                }
            }
        }
    }
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut unmarked = Vec::new();
    visit(&ui, &mut unmarked);
    assert!(
        unmarked.is_empty(),
        "overflow: elide without a `// value` comment (messages must wrap):\n{}",
        unmarked.join("\n")
    );
    // The home keeps elide for the client picker, the channel menu and the rail's game names only.
    let launcher = std::fs::read_to_string(ui.join("screens/launcher.slint")).unwrap();
    assert_eq!(
        launcher.matches("overflow: elide;").count(),
        5,
        "version picker, channel menu and the rail's game names"
    );
}
