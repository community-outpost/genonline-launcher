//! These tests drive the upgrade framing of setup on the headless software renderer.
//! When an old Generals Online launcher is found, setup runs Welcome › Upgrade. The launcher marks
//! the upgrade with `setup-upgrade` and offers no shortcut switches (`offer-shortcuts`).

use genonline_launcher::Language;
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{cell::Cell, rc::Rc};

use genonline_launcher::ui::*;

const WIDTH: f32 = 1024.;
const HEIGHT: f32 = 576.;
const TITLE: &str = "UPGRADE GENERALS ONLINE";
const LEAD: &str = "The new launcher replaces the old one. Your games, settings and anti-cheat choice stay as they are.";
const READY: &str = "Setup will replace the old launcher with the new one.";
const CRASH_TEXT: &str = "Helps fix crashes in the launcher and the game. No account name is sent.";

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

fn labelled(app: &App, role: AccessibleRole, label: &str) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(role))
        .collect()
}

fn one(app: &App, role: AccessibleRole, label: &str) -> ElementHandle {
    let found = labelled(app, role, label);
    assert_eq!(found.len(), 1, "exactly one {role:?} labelled {label:?}");
    found.into_iter().next().unwrap()
}

fn has_text(app: &App, text: &str) -> bool {
    !labelled(app, AccessibleRole::Text, text).is_empty()
}

fn line(name: &str, admin: bool) -> ReadyRow {
    ReadyRow {
        name: name.into(),
        note: "".into(),
        admin,
        status: "".into(),
        done: false,
        state: 0,
    }
}

/// The upgrade from the Inno install: its all-users pieces need the one prompt.
fn upgrade_lines() -> Vec<ReadyRow> {
    vec![
        line("Remove the old launcher", true),
        line("Generals Online launcher", false),
    ]
}

fn upgrade_at(stage: i32, steps: Vec<ReadyRow>) -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window()
        .set_size(slint::LogicalSize::new(WIDTH, HEIGHT));
    app.set_stage(stage);
    app.set_setup_upgrade(true);
    app.set_offer_shortcuts(false);
    app.set_launcher_version("2026.11.0".into());
    app.set_game_path(r"C:\Demo\Zero Hour".into());
    app.set_needs_admin(steps.iter().any(|s| s.admin && !s.done));
    app.set_ready_steps(ModelRc::new(VecModel::from(steps)));
    slint::platform::update_timers_and_animations();
    app
}

#[test]
fn the_upgrade_sidebar_lists_welcome_and_upgrade_only() {
    let app = upgrade_at(0, upgrade_lines());
    for step in ["Welcome", "Upgrade"] {
        assert_eq!(
            labelled(&app, AccessibleRole::Text, step).len(),
            1,
            "step {step}"
        );
    }
    for step in ["Games", "Anti-cheat", "Install"] {
        assert!(!has_text(&app, step), "no {step} step in an upgrade");
    }
    assert!(has_text(&app, "Launcher 2026.11.0"));
}

#[test]
fn the_upgrade_welcome_says_only_the_launcher_is_replaced() {
    let app = upgrade_at(0, upgrade_lines());
    assert!(has_text(&app, TITLE));
    assert!(has_text(&app, LEAD));
    assert!(!has_text(&app, "WELCOME TO GENERALS ONLINE"));
    // The language cards stay.
    for name in ["English", "Deutsch", "Русский", "العربية"] {
        one(&app, AccessibleRole::RadioButton, name);
    }
    let advanced = Rc::new(Cell::new(false));
    let a = advanced.clone();
    app.on_advance(move || a.set(true));
    assert!(labelled(&app, AccessibleRole::Button, "Get started").is_empty());
    one(&app, AccessibleRole::Button, "Continue").invoke_accessible_default_action();
    assert!(advanced.get());
}

#[test]
fn the_upgrade_ready_step_replaces_the_launcher_without_shortcut_switches() {
    let app = upgrade_at(3, upgrade_lines());
    assert!(has_text(&app, READY));
    assert!(!has_text(&app, "Setup will set up Zero Hour."));
    assert!(has_text(&app, "Remove the old launcher"));
    assert!(has_text(&app, "Admin"));
    assert!(has_text(
        &app,
        "Windows asks for administrator permission once"
    ));
    // There are no shortcut switches, and the crash report switch stays.
    assert!(labelled(&app, AccessibleRole::Switch, "Desktop shortcut").is_empty());
    assert!(labelled(&app, AccessibleRole::Switch, "Start menu shortcut").is_empty());
    assert_eq!(
        one(&app, AccessibleRole::Switch, "Send crash reports").accessible_checked(),
        Some(true)
    );
    assert!(has_text(&app, CRASH_TEXT));
    // The button is Upgrade (with the shield), not Install, and Back returns to Welcome.
    let (upgraded, back) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
    let (u, b) = (upgraded.clone(), back.clone());
    app.on_create_profile(move || u.set(true));
    app.on_go_back(move || b.set(true));
    assert!(labelled(&app, AccessibleRole::Button, "Install").is_empty());
    one(&app, AccessibleRole::Button, "Upgrade").invoke_accessible_default_action();
    assert!(upgraded.get());
    one(&app, AccessibleRole::Button, "Back").invoke_accessible_default_action();
    assert!(back.get());
}

#[test]
fn an_upgrade_without_the_inno_pieces_never_asks() {
    let app = upgrade_at(3, vec![line("Generals Online launcher", false)]);
    assert!(has_text(&app, READY));
    assert!(!has_text(
        &app,
        "Windows asks for administrator permission once"
    ));
    one(&app, AccessibleRole::Button, "Upgrade");
}

/// A fresh install keeps its four steps and its own framing.
#[test]
fn a_fresh_install_keeps_its_framing() {
    let app = upgrade_at(0, upgrade_lines());
    app.set_setup_upgrade(false);
    app.set_offer_shortcuts(true);
    slint::platform::update_timers_and_animations();
    for step in ["Welcome", "Games", "Anti-cheat", "Install"] {
        assert!(has_text(&app, step), "{step}");
    }
    assert!(has_text(&app, "WELCOME TO GENERALS ONLINE"));
    assert!(!has_text(&app, TITLE));
    one(&app, AccessibleRole::Button, "Get started");
    app.set_stage(3);
    slint::platform::update_timers_and_animations();
    assert!(!has_text(&app, READY));
    one(&app, AccessibleRole::Button, "Install");
    one(&app, AccessibleRole::Switch, "Desktop shortcut");
}

/// A fresh install on a machine without a place for shortcuts keeps its framing and offers no
/// shortcut switches.
#[test]
fn a_fresh_install_without_shortcut_places_is_not_an_upgrade() {
    let app = upgrade_at(0, upgrade_lines());
    app.set_setup_upgrade(false);
    slint::platform::update_timers_and_animations();
    for step in ["Welcome", "Games", "Anti-cheat", "Install"] {
        assert!(has_text(&app, step), "{step}");
    }
    assert!(!has_text(&app, TITLE));
    app.set_stage(3);
    slint::platform::update_timers_and_animations();
    one(&app, AccessibleRole::Button, "Install");
    assert!(labelled(&app, AccessibleRole::Switch, "Desktop shortcut").is_empty());
}

fn texts(app: &App) -> Vec<(String, (f32, f32, f32, f32))> {
    ElementQuery::from_root(app)
        .match_type_name("Text")
        .find_all()
        .into_iter()
        .filter(|e| e.computed_opacity() > 0.01)
        .filter_map(|e| {
            let label = e.accessible_label()?.to_string();
            let (at, size) = (e.absolute_position(), e.size());
            (!label.is_empty()).then_some((label, (at.x, at.y, size.width, size.height)))
        })
        .collect()
}

/// The upgrade's Welcome and Ready fit the window in every language, and the page texts never overlap.
#[test]
fn the_upgrade_screens_fit_in_every_language() {
    let app = upgrade_at(0, upgrade_lines());
    let mut problems = Vec::new();
    for language in [
        Language::English,
        Language::German,
        Language::Russian,
        Language::Arabic,
    ] {
        language.select_for_slint();
        app.global::<Theme>()
            .set_joined_script(language.joins_letters());
        app.global::<Locale>().set_rtl(language.is_rtl());
        app.set_language(language.index());
        for stage in [0, 3] {
            app.set_stage(stage);
            slint::platform::update_timers_and_animations();
            let found = texts(&app);
            for (label, (x, y, w, h)) in &found {
                if *x < -0.6 || *y < -0.6 || x + w > WIDTH + 0.6 || y + h > HEIGHT + 0.6 {
                    problems.push(format!(
                        "{language:?} stage {stage}: {label:?} leaves the window"
                    ));
                }
            }
            let page: Vec<_> = found
                .iter()
                .filter(|(_, (x, _, w, _))| {
                    if language.is_rtl() {
                        x + w <= WIDTH - 260. + 0.6
                    } else {
                        *x >= 260. - 0.6
                    }
                })
                .collect();
            for (i, (a, (ax, ay, aw, ah))) in page.iter().enumerate() {
                for (b, (bx, by, bw, bh)) in &page[i + 1..] {
                    let w = (ax + aw).min(bx + bw) - ax.max(*bx);
                    let h = (ay + ah).min(by + bh) - ay.max(*by);
                    if w > 1. && h > 1. {
                        problems.push(format!("{language:?} stage {stage}: {a:?} overlaps {b:?}"));
                    }
                }
            }
        }
    }
    Language::English.select_for_slint();
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
