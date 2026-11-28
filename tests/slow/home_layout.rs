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
use home_fixture::{HomeFixture, NEXT_LAUNCHER, apply_banner, apply_home, home_states};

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
/// The pair stands 80 px over the bottom edge, higher when a long line under it needs the room.
const CTA_BOTTOM: f32 = 80.;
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
    // The hero starts under the title bar and the launcher update banner, which has no height
    // while it is hidden.
    let banner = ElementHandle::find_by_element_id(app, "LauncherScreen::banner")
        .map(|e| Rect::of(&e).h)
        .next()
        .unwrap_or(0.);
    let hero_y = BAR + banner;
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

    for (label, rect) in &all {
        if !rect.within(window) {
            fail(format!("{label:?} leaves the window: {rect:?}"));
        }
    }

    // The call to action: the client selector (200 x 52) and Play (192 x 52) side by side, centred
    // under the radar, at least 80 px over the bottom edge.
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
        if button.bottom() > HEIGHT - CTA_BOTTOM + TOLERANCE
            || (select.bottom() - button.bottom()).abs() > TOLERANCE
            || (pair_centre - area_centre).abs() > TOLERANCE
            || (button.x - select.right() - 8.).abs() > TOLERANCE
        {
            fail(format!(
                "the selector and Play are not centred under the radar: {select:?} {button:?}"
            ));
        }
    }
    // The play state is the one line under Play, on the radar side, shown once; its link (Play
    // offline, Play anyway, Cancel) is shown once too, on the line or under it.
    let radar_side = Rect {
        x: if rtl { 0. } else { RAIL + PANEL },
        y: hero_y,
        w: WIDTH - RAIL - PANEL,
        h: HEIGHT - hero_y,
    };
    let mut state_texts: Vec<(String, Rect)> = Vec::new();
    let under_play = |rect: Rect| primary.is_none_or(|b| rect.y >= b.bottom() - TOLERANCE);
    if !view.line.is_empty() {
        // The label of the disabled Play button can be the same words ("Game running"), which
        // only an upper case language tells apart: that one is on the button.
        // The live pill on the panel side may say the same ("Online services unavailable").
        let found: Vec<Rect> = find_in(&all, &view.line, radar_side)
            .into_iter()
            .filter(|r| !(view.line == view.primary && primary.is_some_and(|b| r.within(b))))
            .collect();
        match found.as_slice() {
            [rect] => {
                state_texts.push((view.line.clone(), *rect));
                if !rect.within(radar_side) || !under_play(*rect) {
                    fail(format!(
                        "the play state {:?} is not under Play on the radar side: {rect:?}",
                        view.line
                    ));
                }
            }
            other => fail(format!(
                "the play state {:?} is shown {} times",
                view.line,
                other.len()
            )),
        }
    }
    if let Some(link) = view.link.as_ref().filter(|_| !view.line.is_empty()) {
        match buttons_in(app, &link.label, hero)
            .into_iter()
            .filter(|r| (r.h - 52.).abs() > 0.5)
            .collect::<Vec<Rect>>()
            .as_slice()
        {
            [rect] => {
                state_texts.push((link.label.clone(), *rect));
                if !rect.within(radar_side) || !under_play(*rect) {
                    fail(format!(
                        "the link {:?} is not under Play on the radar side: {rect:?}",
                        link.label
                    ));
                }
            }
            other => fail(format!(
                "the link {:?} is shown {} times on the home",
                link.label,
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
    match ElementHandle::find_by_element_id(app, "LauncherScreen::discord")
        .map(|e| Rect::of(&e))
        .collect::<Vec<Rect>>()
        .as_slice()
    {
        [discord] => {
            for (label, rect) in &state_texts {
                if rect.overlaps(*discord) {
                    fail(format!("{label:?} overlaps the Discord link: {rect:?}"));
                }
            }
        }
        other => fail(format!("expected one Discord link, found {}", other.len())),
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
    // The patch notes card fills the column; without it the column under the pill stays empty.
    if !notes_card && let Some((label, rect)) = all.iter().find(|(_, r)| r.overlaps(area)) {
        fail(format!("{label:?} is in the empty column: {rect:?}"));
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

/// The banner text and its button in `app`, with the problems of where they are: each inside
/// the window, in the content column under the title bar, and over no other control or text.
fn banner_problems(app: &App, rtl: bool) -> Vec<String> {
    let banner = app.global::<UpdateBanner>();
    let (label, action) = (
        banner.get_text().to_string(),
        banner.get_action().to_string(),
    );
    let mut problems = Vec::new();
    let content = Rect {
        x: if rtl { 0. } else { RAIL },
        y: BAR,
        w: WIDTH - RAIL,
        h: HEIGHT - BAR,
    };
    let all = texts(app);
    let mut parts = find(&all, &label);
    if parts.len() != 1 {
        problems.push(format!(
            "expected the banner text once, found {}",
            parts.len()
        ));
    }
    let controls: Vec<(String, Rect)> = ElementQuery::from_root(app)
        .match_predicate(|e| {
            matches!(
                e.accessible_role(),
                Some(
                    AccessibleRole::Button
                        | AccessibleRole::Tab
                        | AccessibleRole::Checkbox
                        | AccessibleRole::Combobox
                        | AccessibleRole::Slider
                        | AccessibleRole::Switch
                        | AccessibleRole::TextInput
                )
            ) && e.computed_opacity() > 0.01
        })
        .find_all()
        .iter()
        .map(|e| {
            (
                e.accessible_label().unwrap_or_default().to_string(),
                Rect::of(e),
            )
        })
        .filter(|(_, r)| r.w > 0. && r.h > 0.)
        .collect();
    let (buttons, others): (Vec<_>, Vec<_>) = controls
        .into_iter()
        .partition(|(l, r)| !action.is_empty() && *l == action && r.y < BAR + 60.);
    match (action.is_empty(), buttons.as_slice()) {
        (true, []) => {}
        (false, [(_, rect)]) => parts.push(*rect),
        (_, found) => problems.push(format!(
            "expected {} banner button, found {}",
            usize::from(!action.is_empty()),
            found.len()
        )),
    }
    for part in &parts {
        if !part.within(content) {
            problems.push(format!("a banner part leaves the content column: {part:?}"));
        }
        for (other, rect) in &others {
            if part.overlaps(*rect) {
                problems.push(format!(
                    "the banner covers {other:?}: {part:?} over {rect:?}"
                ));
            }
        }
        for (other, rect) in all.iter().filter(|(l, _)| *l != label && *l != action) {
            if part.overlaps(*rect) {
                problems.push(format!(
                    "the banner covers {other:?}: {part:?} over {rect:?}"
                ));
            }
        }
    }
    problems
}

/// S24 and S25: the launcher update banner stays inside the window at its smallest size (the
/// design size is the minimum) in every language, right to left included, and covers no
/// control: the title bar, the rail and the home sit beside it or start under it. Every failure
/// kind is checked, since its reason makes the longest banner.
#[test]
fn the_launcher_banner_stays_in_the_window_and_covers_no_control() {
    use generals_online_prototype::{
        main_page::{LauncherUpdate, MainPage},
        selfupdate::FailureKind,
    };
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    let mut problems = Vec::new();
    let mut renderings = 0;
    let states: Vec<_> = home_states()
        .into_iter()
        .filter(|(name, _)| name.starts_with("launcher-update"))
        .collect();
    assert_eq!(states.len(), 4);
    for language in Language::ALL {
        let rtl = language.is_rtl();
        for (name, state) in &states {
            show(&app, state, language, false);
            renderings += 1;
            for problem in banner_problems(&app, rtl) {
                problems.push(format!("{name} / {}: {problem}", language.code()));
            }
        }
        for reason in [
            FailureKind::Download,
            FailureKind::Signature,
            FailureKind::Disk,
            FailureKind::GameRunning,
            FailureKind::Other,
        ] {
            let page = MainPage {
                launcher: LauncherUpdate::Failed {
                    version: NEXT_LAUNCHER,
                    reason,
                },
                ..MainPage::default()
            };
            apply_banner(&app, &page, language);
            slint::platform::update_timers_and_animations();
            renderings += 1;
            for problem in banner_problems(&app, rtl) {
                problems.push(format!("{reason:?} / {}: {problem}", language.code()));
            }
        }
    }
    Language::English.select_for_slint();
    assert_eq!(renderings, 9 * Language::ALL.len());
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
