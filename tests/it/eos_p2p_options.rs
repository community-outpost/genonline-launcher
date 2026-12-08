//! The "EOS P2P" switch under Options › Online › Anti-cheat shows only for the renamed
//! client. With Easy Anti-Cheat it is on and locked, and otherwise it reports a toggle instead of
//! flipping itself.

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, rc::Rc};

use genonline_launcher::ui::*;

const EOS_P2P: &str = "EOS P2P";
const HINT: &str =
    "Connects you through Epic's relay when a direct connection to another player fails.";
const LOCKED: &str = "Always on with Easy Anti-Cheat.";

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

/// Opens Options on Online with both providers installed and `provider` in use, where 0 is Easy Anti-Cheat and 1 is Generals Online Anti-Cheat.
fn content(provider: i32, eos_p2p: bool) -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1280., 800.));
    app.set_stage(4);
    app.set_launcher_view(1);
    app.set_options_tab(4);
    let info = app.global::<ContentInfo>();
    info.set_anticheat_options(ModelRc::new(VecModel::from(vec![
        SharedString::from("Easy Anti-Cheat"),
        SharedString::from("Generals Online Anti-Cheat"),
    ])));
    info.set_anticheat_index(provider);
    info.set_eos_p2p_locked(provider == 0);
    info.set_eos_p2p(eos_p2p || provider == 0);
    slint::platform::update_timers_and_animations();
    app
}

fn switches(app: &App) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, EOS_P2P)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Switch))
        .collect()
}

fn switch(app: &App) -> ElementHandle {
    let found = switches(app);
    assert_eq!(found.len(), 1, "one EOS P2P switch");
    found.into_iter().next().unwrap()
}

/// Records every value the switch reports through `eos-p2p-toggled`.
fn record_toggles(app: &App) -> Rc<RefCell<Vec<bool>>> {
    let toggled = Rc::new(RefCell::new(Vec::new()));
    let sink = toggled.clone();
    app.global::<ContentInfo>()
        .on_eos_p2p_toggled(move |on| sink.borrow_mut().push(on));
    toggled
}

fn has_text(app: &App, text: &str) -> bool {
    ElementHandle::find_by_accessible_label(app, text)
        .any(|e| e.accessible_role() == Some(AccessibleRole::Text))
}

#[test]
fn the_eos_p2p_switch_always_shows_under_the_provider() {
    let app = content(1, true);
    assert!(has_text(&app, "Provider"), "the anti-cheat section shows");
    assert_eq!(switches(&app).len(), 1);
    assert!(has_text(&app, HINT));
}

#[test]
fn easy_anticheat_shows_eos_p2p_on_and_locked() {
    let app = content(0, false);
    let found = switch(&app);
    assert_eq!(found.accessible_checked(), Some(true));
    assert_eq!(found.accessible_enabled(), Some(false));
    assert!(has_text(&app, LOCKED));
    let toggled = record_toggles(&app);
    found.invoke_accessible_default_action();
    assert!(toggled.borrow().is_empty());
}

#[test]
fn generals_online_anticheat_reports_the_toggle() {
    let app = content(1, true);
    let found = switch(&app);
    assert_eq!(found.accessible_checked(), Some(true));
    assert_eq!(found.accessible_enabled(), Some(true));
    assert!(has_text(&app, HINT));
    assert!(!has_text(&app, LOCKED));
    let toggled = record_toggles(&app);
    found.invoke_accessible_default_action();
    assert_eq!(*toggled.borrow(), [false]);
    // The owner keeps the state, so the switch still shows the value Rust set.
    assert_eq!(switch(&app).accessible_checked(), Some(true));
}

/// S7: a client.json the launcher could not save shows a line under the Anti-cheat section.
#[test]
fn a_client_json_message_shows_under_the_anticheat_section() {
    const MESSAGE: &str = "Couldn't save this setting. Check the launcher log for details.";
    let app = content(1, true);
    assert!(!has_text(&app, MESSAGE));
    app.global::<ContentInfo>()
        .set_anticheat_message(MESSAGE.into());
    slint::platform::update_timers_and_animations();
    assert!(has_text(&app, MESSAGE));
    app.global::<ContentInfo>()
        .set_anticheat_message(SharedString::default());
    slint::platform::update_timers_and_animations();
    assert!(!has_text(&app, MESSAGE));
}
