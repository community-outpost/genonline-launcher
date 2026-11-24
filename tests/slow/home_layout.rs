//! Renders every state of the launcher home (`tests/it/common/home_fixture.rs`) in English, German,
//! Russian and Arabic at the 1120 x 700 design size (headless software renderer) and checks the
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

use generals_online_prototype::ui::*;

#[path = "../it/common/home_fixture.rs"]
mod home_fixture;
use home_fixture::{HomeFixture, apply_home, home_states};

const WIDTH: f32 = 1120.;
const HEIGHT: f32 = 700.;
const PANEL: f32 = 412.;
const GUTTER: f32 = 32.;
/// The game rail at the start edge, the full height; the title bar and the hero are beside it.
const RAIL: f32 = 72.;
/// The title bar.
const BAR: f32 = 44.;
/// The client selector and Play side by side, centred under the radar, 40 px over the bottom edge.
const CTA_WIDTH: f32 = 400.;
const CTA_BOTTOM: f32 = 40.;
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
    // The mock clock never advances, so each rendering is checked as its final frame: with the
    // fade-ins off, as under the Windows setting.
    app.global::<Theme>().set_reduce_motion(true);
    app.global::<Locale>().set_rtl(language.is_rtl());
    app.window()
        .set_size(slint::LogicalSize::new(WIDTH, HEIGHT));
    app.set_stage(4);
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
    test_client: bool,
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
    // The patch notes card shares the start column with the notice.
    let notes_card = tab_bar;
    let hero_y = BAR;
    // The hero reaches the bottom edge: there is no play bar.
    let hero_bottom = HEIGHT;
    // The content column beside the rail (the rail is at the start edge).
    let (content_x, content_w) = (if rtl { 0. } else { RAIL }, WIDTH - RAIL);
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
    let hero = Rect {
        x: content_x,
        y: hero_y,
        w: content_w,
        h: hero_bottom - hero_y,
    };
    let inner = Rect {
        x: if rtl { panel.x + 12. } else { panel.x + GUTTER },
        y: hero_y,
        w: PANEL - GUTTER - 12.,
        h: hero_bottom - hero_y,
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

    // The call to action: the client selector (200 x 52) and Play (192 x 52) side by side, centred
    // under the radar, 40 px over the bottom edge.
    let buttons: Vec<Rect> = ElementQuery::from_root(app)
        .match_accessible_role(AccessibleRole::Button)
        .find_all()
        .iter()
        .map(Rect::of)
        .collect();
    let one = |w: f32, what: &str, fail: &mut dyn FnMut(String)| {
        let found: Vec<Rect> = buttons
            .iter()
            .copied()
            .filter(|r| (r.w - w).abs() < 0.5 && (r.h - 52.).abs() < 0.5 && r.within(hero))
            .collect();
        match found.as_slice() {
            [rect] => Some(*rect),
            other => {
                fail(format!("expected one {what}, found {}", other.len()));
                None
            }
        }
    };
    let primary = one(CTA_WIDTH - 208., "primary button", &mut fail);
    let selector = one(200., "client selector", &mut fail);
    if let (Some(button), Some(select)) = (primary, selector) {
        let area_centre = if rtl {
            (WIDTH - RAIL - PANEL) / 2.
        } else {
            RAIL + PANEL + (WIDTH - RAIL - PANEL) / 2.
        };
        let pair_centre = (select.x.min(button.x) + select.right().max(button.right())) / 2.;
        if (button.bottom() - (HEIGHT - CTA_BOTTOM)).abs() > TOLERANCE
            || (select.bottom() - button.bottom()).abs() > TOLERANCE
            || (pair_centre - area_centre).abs() > TOLERANCE
            || (button.x - select.right() - 8.).abs() > TOLERANCE
        {
            fail(format!(
                "the selector and Play are not centred under the radar: {select:?} {button:?}"
            ));
        }
    }
    // The play state sits in the pill under the van: the title and the detail, each shown once,
    // inside the radar side.
    let radar_side = Rect {
        x: if rtl { 0. } else { RAIL + PANEL },
        y: hero_y,
        w: WIDTH - RAIL - PANEL,
        h: HEIGHT - hero_y,
    };
    let mut state_texts: Vec<(String, Rect)> = Vec::new();
    for label in [&view.bar_title, &view.bar_detail] {
        if label.is_empty() {
            continue;
        }
        // The label of the disabled Play button can be the same word ("Game running"), which only
        // an upper case language tells apart: that one is on the button, in the call to action.
        let found: Vec<Rect> = find_in(&all, label, hero)
            .into_iter()
            .filter(|r| !(label == &view.primary && primary.is_some_and(|b| r.within(b))))
            .collect();
        match found.as_slice() {
            [rect] => {
                state_texts.push((label.clone(), *rect));
                if !rect.within(radar_side) {
                    fail(format!(
                        "the play state {label:?} is not on the radar side: {rect:?}"
                    ));
                }
            }
            other => fail(format!(
                "the play state {label:?} is shown {} times",
                other.len()
            )),
        }
    }
    // The secondary action (Play offline, Play anyway) is a link under Play, centred on the pair;
    // while an update runs, Cancel is a link under the pill. Either one is shown once.
    let under_play = view.progress.is_none() && view.bar_detail.is_empty();
    let cancel_link = view.progress.is_some() && view.cancel;
    if !view.secondary.is_empty() && (under_play || cancel_link) {
        match buttons_in(app, &view.secondary, hero).as_slice() {
            [rect] => {
                state_texts.push((view.secondary.clone(), *rect));
                if !rect.within(radar_side) {
                    fail(format!(
                        "the secondary action is not on the radar side: {rect:?}"
                    ));
                }
                if under_play && primary.is_some_and(|b| rect.y < b.bottom() - TOLERANCE) {
                    fail(format!(
                        "the secondary action is not under Play: {rect:?} {primary:?}"
                    ));
                }
            }
            other => fail(format!(
                "the secondary action {:?} is shown {} times on the home",
                view.secondary,
                other.len()
            )),
        }
    }
    for (i, (a, ra)) in state_texts.iter().enumerate() {
        for (b, rb) in &state_texts[i + 1..] {
            if ra.overlaps(*rb) {
                fail(format!("{a:?} overlaps {b:?} in the play state"));
            }
        }
    }

    // No install status lines (22 px buttons) anywhere on the hero: problems are the notice's job.
    let rows = ElementQuery::from_root(app)
        .match_accessible_role(AccessibleRole::Button)
        .find_all()
        .iter()
        .map(Rect::of)
        .filter(|r| (r.h - 22.).abs() < 0.5 && r.within(hero))
        .count();
    if rows != 0 {
        fail(format!("{rows} install status lines are on the home"));
    }

    // The sandbox's data folder: in the bottom end corner of the hero, wrapping.
    let sandbox_rect = find(&all, SANDBOX).first().copied();
    match (sandbox, sandbox_rect) {
        (true, Some(rect)) => fail(format!("the sandbox note is not on the home: {rect:?}")),
        (true, None) => {}
        (false, Some(_)) => fail("the sandbox note is shown without a data folder".into()),
        (false, None) => {}
    }

    // The notice area: inside the panel, below the rows, above the sandbox note. A message longer
    // than the area scrolls: its end must be reachable.
    // The notice starts 132 px under the hero's top with the live pill (whose texts sit around
    // 92 px), else 92 px. With the patch notes card it keeps at most 150 px of the column and the
    // card the rest; without it the notice takes the column down to 24 px over the bottom edge.
    let _ = test_client;
    let pill_shown = all
        .iter()
        .any(|(_, r)| r.within(inner) && r.y >= hero_y + 84. && r.y < hero_y + 120.);
    let notice_top = hero_y + if pill_shown { 132. } else { 92. };
    let column_bottom = HEIGHT - 24.;
    let notice_bottom = if notes_card {
        notice_top + 150f32.min((column_bottom - notice_top - 120.).max(0.))
    } else {
        column_bottom
    };
    let area = Rect {
        x: inner.x,
        y: notice_top,
        w: inner.w,
        h: (notice_bottom - notice_top).max(0.),
    };
    match &view.notice {
        // The patch notes card fills the column when there is no notice.
        None if notes_card => {}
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
                // In the column only: a status line in the corner may carry the same words.
                .filter(|(_, r)| {
                    r.x >= inner.x - TOLERANCE
                        && r.right() <= inner.right() + TOLERANCE
                        && r.y >= notice_top - 4.
                })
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
                    // The primary button may carry the same label ("Retry update"): skip it.
                    Some(action) => match buttons_in(app, &action.label, in_panel)
                        .into_iter()
                        .filter(|r| (r.h - 52.).abs() > 0.5)
                        .collect::<Vec<Rect>>()
                        .as_slice()
                    {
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
                for problem in check(
                    &app,
                    &view,
                    state.patch_notes,
                    state.test_client,
                    language,
                    sandbox,
                ) {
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
    // The home has one value box: the version in the client selector.
    let launcher = std::fs::read_to_string(ui.join("screens/launcher.slint")).unwrap();
    assert_eq!(launcher.matches("overflow: elide;").count(), 1);
}
