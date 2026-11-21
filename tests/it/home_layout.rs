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

slint::include_modules!();

#[path = "common/home_fixture.rs"]
mod home_fixture;
use home_fixture::{HomeFixture, apply_home, home_states};

const WIDTH: f32 = 1120.;
const HEIGHT: f32 = 700.;
const PANEL: f32 = 320.;
const GUTTER: f32 = 28.;
/// The game rail at the start edge; the hero is laid out beside it.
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
    // The tabs float on the hero (a pill on its top edge): the hero starts under the title bar.
    let _ = tab_bar;
    let hero_y = 32.;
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

    // The play state on the radar side, above the primary button: the title, the detail or the
    // secondary action, each shown once, inside the radar side and never overlapping.
    let primary: Vec<Rect> = ElementQuery::from_root(app)
        .match_accessible_role(AccessibleRole::Button)
        .find_all()
        .iter()
        .map(Rect::of)
        .filter(|r| (r.w - 260.).abs() < 0.5 && (r.h - 60.).abs() < 0.5 && r.within(panel))
        .collect();
    let primary = match primary.as_slice() {
        [rect] => Some(*rect),
        other => {
            fail(format!(
                "expected one primary button, found {}",
                other.len()
            ));
            None
        }
    };
    // At the bottom of the column, 28 px over the bottom edge.
    if let Some(button) = primary
        && ((button.bottom() - (HEIGHT - 28.)).abs() > TOLERANCE
            || (button.x - inner.x).abs() > TOLERANCE && !rtl
            || (button.right() - inner.right()).abs() > TOLERANCE && rtl)
    {
        fail(format!(
            "the primary button is not at the bottom of the column, 28 px over the edge: {button:?}"
        ));
    }
    // The state inside the button: the progress detail, else the title unless it only repeats
    // the button's own label. The other one is not on the radar side at all.
    let detail = if !view.bar_detail.is_empty() {
        Some(&view.bar_detail)
    } else if view.bar_title != view.primary {
        Some(&view.bar_title)
    } else {
        None
    };
    let mut state_texts: Vec<(String, Rect)> = Vec::new();
    for label in [&view.bar_title, &view.bar_detail] {
        if label.is_empty() {
            continue;
        }
        let found = find_in(&all, label, hero);
        if Some(label) == detail {
            match found.as_slice() {
                [rect] => {
                    state_texts.push((label.clone(), *rect));
                    if let Some(button) = primary
                        && !rect.within(button)
                    {
                        fail(format!(
                            "the play state {label:?} is not inside the primary button: {rect:?} {button:?}"
                        ));
                    }
                }
                other => fail(format!(
                    "the play state {label:?} is shown {} times",
                    other.len()
                )),
            }
        } else if !found.is_empty() && label != &view.primary {
            fail(format!(
                "the play state {label:?} is shown although the button carries {detail:?}"
            ));
        }
    }
    // The secondary action (Play offline, Play anyway) is a link beside the button, on its line.
    if view.bar_detail.is_empty() && !view.secondary.is_empty() {
        match buttons_in(app, &view.secondary, hero).as_slice() {
            [rect] => {
                state_texts.push((view.secondary.clone(), *rect));
                let beside = if rtl {
                    rect.right() <= primary.map_or(0., |b| b.x) + TOLERANCE
                } else {
                    rect.x >= primary.map_or(WIDTH, |b| b.right()) - TOLERANCE
                };
                let on_line = primary.is_some_and(|b| {
                    rect.y >= b.y - TOLERANCE && rect.bottom() <= b.bottom() + TOLERANCE
                });
                if !beside || !on_line {
                    fail(format!(
                        "the secondary action is not beside the primary button: {rect:?} {primary:?}"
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
    // The notice starts 144 px under the hero's top with the live pill (whose texts sit around
    // 102 px), else 104 px.
    let pill_shown = all
        .iter()
        .any(|(_, r)| r.within(inner) && r.y >= hero_y + 94. && r.y < hero_y + 130.);
    let notice_top = hero_y + if pill_shown { 144. } else { 104. };
    // The client selector (260 x 52) sits 8 px above the primary button; the notice area ends
    // 16 px above the selector.
    let selector = ElementQuery::from_root(app)
        .match_accessible_role(AccessibleRole::Button)
        .find_all()
        .iter()
        .map(Rect::of)
        .find(|r| (r.w - 260.).abs() < 0.5 && (r.h - 52.).abs() < 0.5 && r.within(panel));
    match (selector, primary) {
        (Some(sel), Some(button)) if (sel.bottom() + 8. - button.y).abs() > TOLERANCE => fail(
            format!("the client selector is not 8 px above Play: {sel:?} {button:?}"),
        ),
        (None, _) if test_client => fail("the client selector is missing".into()),
        (Some(_), _) if !test_client => fail("a client selector without a test client".into()),
        _ => {}
    }
    let content_bottom = selector.map_or_else(
        || primary.map_or(hero_bottom - 14., |b| b.y - 16.),
        |r| r.y - 16.,
    );
    let notice_bottom = content_bottom;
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
                        .filter(|r| (r.h - 60.).abs() > 0.5)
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
    // The home has no value boxes left: nothing on it elides.
    let launcher = std::fs::read_to_string(ui.join("screens/launcher.slint")).unwrap();
    assert_eq!(launcher.matches("overflow: elide;").count(), 0);
}
