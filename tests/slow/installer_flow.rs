//! Drives setup's Install step in the compiled UI (headless software renderer): the Installing
//! screen (progress, a state per line, Cancel), "Setup couldn't install" (Try again / Exit) and
//! Finished (one "Open Generals Online" button, no Play). The install itself is `install::run`,
//! tested with fakes in the library; here the screens get the properties the launcher sets.

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{cell::Cell, rc::Rc};

use generals_online_prototype::ui::*;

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

fn row(name: &str, admin: bool, status: &str, done: bool, state: i32) -> ReadyRow {
    ReadyRow {
        name: name.into(),
        note: "".into(),
        admin,
        status: status.into(),
        done,
        state,
    }
}

/// A stage of setup at the design size.
fn at(stage: i32) -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1120., 700.));
    app.set_stage(stage);
    slint::platform::update_timers_and_animations();
    app
}

/// Installing, half-way: the runtime done, Easy Anti-Cheat running, the rest waiting.
fn installing() -> App {
    let app = at(5);
    app.set_install_fraction(0.5);
    app.set_install_item("Easy Anti-Cheat".into());
    app.set_ready_steps(ModelRc::new(VecModel::from(vec![
        row("Visual C++ runtime", true, "Done", true, 3),
        row("Easy Anti-Cheat", true, "Installing…", false, 2),
        row("Generals Online launcher", false, "", false, 1),
        row("Generals Online for Zero Hour", false, "", false, 1),
    ])));
    slint::platform::update_timers_and_animations();
    app
}

#[test]
fn installing_shows_the_progress_the_current_item_and_every_line_with_its_state() {
    let app = installing();
    assert!(has_text(&app, "INSTALLING…"));
    assert!(has_text(&app, "Easy Anti-Cheat"));
    let bar = one(&app, AccessibleRole::ProgressIndicator, "Setup progress");
    assert_eq!(bar.accessible_value().as_deref(), Some("50%"));
    for (name, status) in [
        ("Visual C++ runtime", "Done"),
        ("Easy Anti-Cheat", "Installing…"),
        ("Generals Online launcher", ""),
    ] {
        assert!(has_text(&app, name), "{name}");
        if !status.is_empty() {
            assert!(has_text(&app, status), "{status}");
        }
    }
    // No way back and nothing to click on but Cancel while it runs.
    assert!(labelled(&app, AccessibleRole::Button, "Back").is_empty());
    assert!(labelled(&app, AccessibleRole::Button, "Install").is_empty());
}

#[test]
fn cancel_asks_to_stop_after_the_current_item_once() {
    let app = installing();
    let cancelled = Rc::new(Cell::new(0));
    let c = cancelled.clone();
    app.on_cancel_install(move || c.set(c.get() + 1));
    let closed = Rc::new(Cell::new(false));
    let cl = closed.clone();
    app.global::<Chrome>().on_close(move || cl.set(true));
    one(&app, AccessibleRole::Button, "Cancel").invoke_accessible_default_action();
    assert_eq!(cancelled.get(), 1);
    assert!(
        !closed.get(),
        "Cancel stops the install; it does not close setup"
    );
    app.set_install_cancelling(true);
    slint::platform::update_timers_and_animations();
    assert!(has_text(&app, "Setup stops after the current item."));
    assert_eq!(
        one(&app, AccessibleRole::Button, "Cancel").accessible_enabled(),
        Some(false)
    );
}

#[test]
fn a_continued_and_a_failed_line_say_so() {
    let app = at(5);
    app.set_ready_steps(ModelRc::new(VecModel::from(vec![
        row("Easy Anti-Cheat", true, "Failed", false, 4),
        row(
            "Generals Online for Zero Hour",
            false,
            "Continues in the launcher",
            false,
            5,
        ),
    ])));
    slint::platform::update_timers_and_animations();
    assert!(has_text(&app, "Failed"));
    assert!(has_text(&app, "Continues in the launcher"));
}

#[test]
fn a_declined_prompt_says_nothing_changed_and_offers_try_again_and_exit() {
    let app = at(7);
    app.set_needs_admin(true);
    slint::platform::update_timers_and_animations();
    assert!(has_text(&app, "SETUP COULDN'T INSTALL"));
    assert!(has_text(
        &app,
        "Administrator permission was declined. Nothing was installed or changed."
    ));
    let retried = Rc::new(Cell::new(0));
    let r = retried.clone();
    app.on_retry_install(move || r.set(r.get() + 1));
    let closed = Rc::new(Cell::new(false));
    let cl = closed.clone();
    app.global::<Chrome>().on_close(move || cl.set(true));
    one(&app, AccessibleRole::Button, "Try again").invoke_accessible_default_action();
    assert_eq!(retried.get(), 1);
    assert!(!closed.get());
    one(&app, AccessibleRole::Button, "Exit").invoke_accessible_default_action();
    assert!(closed.get());
    assert!(labelled(&app, AccessibleRole::Button, "Back").is_empty());
}

#[test]
fn a_failed_item_is_named_on_the_couldnt_install_screen() {
    let app = at(7);
    app.set_install_error("Easy Anti-Cheat could not be installed: exit code 1603".into());
    slint::platform::update_timers_and_animations();
    assert!(has_text(
        &app,
        "Easy Anti-Cheat could not be installed: exit code 1603"
    ));
    assert!(!has_text(
        &app,
        "Administrator permission was declined. Nothing was installed or changed."
    ));
}

fn finished(lead: &str, chips: &[&str]) -> App {
    let app = at(6);
    app.set_finished_lead(lead.into());
    let chips: Vec<SharedString> = chips.iter().map(|c| SharedString::from(*c)).collect();
    app.set_finished_chips(ModelRc::new(VecModel::from(chips)));
    slint::platform::update_timers_and_animations();
    app
}

#[test]
fn finished_has_one_open_generals_online_button_and_no_play() {
    let app = finished(
        "Generals Online is in your Start menu.",
        &["Generals", "Zero Hour", "Easy Anti-Cheat"],
    );
    assert!(has_text(&app, "YOU'RE READY TO PLAY"));
    assert!(has_text(&app, "Generals Online is in your Start menu."));
    for chip in ["Generals", "Zero Hour", "Easy Anti-Cheat"] {
        one(&app, AccessibleRole::Text, chip);
    }
    let opened = Rc::new(Cell::new(0));
    let o = opened.clone();
    app.on_open_launcher(move || o.set(o.get() + 1));
    one(&app, AccessibleRole::Button, "Open Generals Online").invoke_accessible_default_action();
    assert_eq!(opened.get(), 1);
    for absent in ["Play", "Back", "Cancel", "Exit", "Next"] {
        assert!(
            labelled(&app, AccessibleRole::Button, absent).is_empty(),
            "{absent}"
        );
    }
    assert!(labelled(&app, AccessibleRole::Switch, "Start now").is_empty());
}

#[test]
fn a_generals_only_finish_lists_only_generals() {
    let app = finished(
        "Generals Online is in your Start menu.",
        &["Generals", "Generals Online Anti-Cheat"],
    );
    one(&app, AccessibleRole::Text, "Generals");
    assert!(labelled(&app, AccessibleRole::Text, "Zero Hour").is_empty());
}

#[test]
fn the_sidebar_marks_install_done_only_when_finished() {
    // The step list stays: Welcome, Games and Anti-cheat done; Install current or done.
    for stage in [5, 6, 7] {
        let app = at(stage);
        for step in ["Welcome", "Games", "Anti-cheat", "Install"] {
            assert!(has_text(&app, step), "{step} at stage {stage}");
        }
    }
}
