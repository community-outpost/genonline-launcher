//! Troubleshooting > Game files renders one row per game with the actions its state offers, and
//! the buttons call the callbacks with the row's index.

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{cell::RefCell, rc::Rc};

use genonline_launcher::{
    Language,
    launcher::game_files::{Busy, Entry, Finding, outcome_message, view},
    text::i18n::tr,
    ui::*,
};

fn row(game: &str, status: &str, fix: bool, undo: bool) -> GameFilesItem {
    GameFilesItem {
        game: game.into(),
        status: status.into(),
        detail: "detail".into(),
        tone: "tan".into(),
        can_fix: fix,
        can_undo: undo,
        busy: false,
        message: "".into(),
        message_error: false,
    }
}

fn troubleshooting(items: Vec<GameFilesItem>) -> App {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .ok();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1152., 1400.));
    app.set_stage(4);
    app.set_launcher_view(1);
    app.set_options_tab(5);
    app.global::<GameFiles>()
        .set_items(ModelRc::new(VecModel::from(items)));
    slint::platform::update_timers_and_animations();
    app
}

fn buttons(app: &App, label: &str) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .collect()
}

fn has_text(app: &App, text: &str) -> bool {
    ElementHandle::find_by_accessible_label(app, text)
        .any(|e| e.accessible_role() == Some(AccessibleRole::Text))
}

#[test]
fn each_game_offers_only_the_actions_its_state_allows() {
    let app = troubleshooting(vec![
        row("Zero Hour", "Problems found", true, true),
        row("Generals", "Healthy", false, false),
    ]);
    assert!(has_text(&app, "GAME FILES"));
    for text in ["Zero Hour", "Generals", "Problems found", "Healthy"] {
        assert!(has_text(&app, text), "{text}");
    }
    assert_eq!(buttons(&app, "Check files").len(), 2);
    assert_eq!(buttons(&app, "Fix files").len(), 1);
    assert_eq!(buttons(&app, "Undo fix").len(), 1);
}

#[test]
fn the_buttons_call_back_with_their_row() {
    let app = troubleshooting(vec![
        row("Zero Hour", "Healthy", false, false),
        row("Generals", "Problems found", true, true),
    ]);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let g = app.global::<GameFiles>();
    let log = calls.clone();
    g.on_check(move |i| log.borrow_mut().push(("check", i)));
    let log = calls.clone();
    g.on_fix(move |i| log.borrow_mut().push(("fix", i)));
    let log = calls.clone();
    g.on_undo(move |i| log.borrow_mut().push(("undo", i)));
    buttons(&app, "Check files")[0].invoke_accessible_default_action();
    buttons(&app, "Fix files")[0].invoke_accessible_default_action();
    buttons(&app, "Undo fix")[0].invoke_accessible_default_action();
    assert_eq!(*calls.borrow(), [("check", 0), ("fix", 1), ("undo", 1)]);
}

#[test]
fn nothing_is_enabled_while_the_game_runs_or_a_row_works() {
    let mut busy = row("Generals", "Fixing\u{2026}", true, true);
    busy.busy = true;
    let app = troubleshooting(vec![row("Zero Hour", "Problems found", true, true), busy]);
    let enabled = |label| {
        buttons(&app, label)
            .iter()
            .map(|b| b.accessible_enabled())
            .collect::<Vec<_>>()
    };
    assert_eq!(enabled("Check files"), [Some(true), Some(false)]);
    app.global::<GameFiles>().set_enabled(false);
    app.set_game_running(true);
    slint::platform::update_timers_and_animations();
    for label in ["Check files", "Fix files", "Undo fix"] {
        assert!(enabled(label).iter().all(|e| *e == Some(false)), "{label}");
    }
    assert!(has_text(&app, "Close the game to check or fix its files."));
}

/// In every language the three buttons stay inside the 1024 px window and do not overlap, in both reading directions.
#[test]
fn the_buttons_fit_the_window_in_every_language() {
    for language in Language::ALL {
        language.select_for_slint();
        let entry = Entry {
            finding: Some(Finding::Fixable(2)),
            can_undo: true,
            message: Some(outcome_message(Busy::Fixing, &Ok(2), language)),
            ..Entry::default()
        };
        let shown = view(&entry, language);
        let item = GameFilesItem {
            game: "Zero Hour".into(),
            status: shown.status.into(),
            detail: shown.detail.into(),
            tone: shown.tone.into(),
            can_fix: shown.can_fix,
            can_undo: shown.can_undo,
            busy: false,
            message: shown.message.into(),
            message_error: false,
        };
        let app = troubleshooting(vec![item]);
        app.window().set_size(slint::LogicalSize::new(1024., 1400.));
        app.global::<Locale>().set_rtl(language.is_rtl());
        slint::platform::update_timers_and_animations();
        let mut boxes = Vec::new();
        for label in ["Check files", "Fix files", "Undo fix"] {
            let found = buttons(&app, tr(language, label));
            assert_eq!(found.len(), 1, "{language:?} {label}");
            let (at, size) = (found[0].absolute_position(), found[0].size());
            assert!(
                at.x >= 0. && at.x + size.width <= 1024.,
                "{language:?} {label} sticks out: {at:?} {size:?}"
            );
            boxes.push((at.x, at.x + size.width));
        }
        boxes.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(
            boxes.windows(2).all(|pair| pair[0].1 <= pair[1].0),
            "{language:?} buttons overlap: {boxes:?}"
        );
    }
    Language::English.select_for_slint();
}
