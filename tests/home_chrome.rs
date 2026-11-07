//! Drives the window chrome of the launcher home in the compiled UI (headless software renderer):
//! the 32 px title bar with its caption buttons and icon buttons, the game rail at the start edge,
//! the tab bar that exists only with more than one page, and the start-side panel: the status rows
//! that open Troubleshooting, the notice area with its button and the sandbox's data folder.

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{
    ComponentHandle, LogicalPosition,
    platform::{PointerEventButton, WindowEvent},
};
use std::{cell::Cell, rc::Rc};

slint::include_modules!();

/// The game rail at the start edge; the hero, the play bar and Options are beside it.
const RAIL: f32 = 64.;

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

fn click(app: &App, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let window = app.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

/// The launcher home at the design size.
fn home() -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(960., 600.));
    app.set_stage(3);
    app.set_launcher_view(0);
    app.set_anticheat_value("Ready".into());
    app.set_patch_value("1.0.1".into());
    app.set_runtime_value("Installed".into());
    app.set_has_stats(true);
    slint::platform::update_timers_and_animations();
    app
}

fn elements(app: &App, role: AccessibleRole, label: &str) -> Vec<ElementHandle> {
    let wanted = label.to_owned();
    ElementQuery::from_root(app)
        .match_accessible_role(role)
        .match_predicate(move |e| e.accessible_label().is_some_and(|l| l == wanted))
        .find_all()
}

fn element(app: &App, role: AccessibleRole, label: &str) -> ElementHandle {
    elements(app, role, label)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("no {role:?} labelled {label:?}"))
}

fn centre(element: &ElementHandle) -> (f32, f32) {
    let (at, size) = (element.absolute_position(), element.size());
    (at.x + size.width / 2., at.y + size.height / 2.)
}

#[test]
fn caption_buttons_are_windows_11_sized_and_flush_with_the_corner() {
    let app = home();
    let close = element(&app, AccessibleRole::Button, "Close");
    let minimise = element(&app, AccessibleRole::Button, "Minimise");
    for (button, x) in [(&minimise, 868.), (&close, 914.)] {
        let (at, size) = (button.absolute_position(), button.size());
        assert_eq!((at.x, at.y), (x, 0.), "flush with the top of the window");
        assert_eq!((size.width, size.height), (46., 32.));
    }

    // Right-to-left keeps the controls in the top-right corner.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let close = element(&app, AccessibleRole::Button, "Close");
    assert_eq!(close.absolute_position().x, 914.);
}

#[test]
fn the_title_bar_names_the_window_in_its_centre() {
    let app = home();
    let texts: Vec<ElementHandle> = texts_labelled(&app, "Generals Online");
    let title = texts.first().expect("the title is in the title bar");
    let (at, size) = (title.absolute_position(), title.size());
    assert!(
        at.y >= 0. && at.y + size.height <= 32.,
        "in the title bar: {at:?} {size:?}"
    );
    assert!(
        (at.x + size.width / 2. - 480.).abs() < 1.,
        "centred in the window: {at:?} {size:?}"
    );
}

#[test]
fn the_title_bar_only_drags_and_the_rail_navigates() {
    let app = home();
    let (dragged, helped, closed) = (
        Rc::new(Cell::new(0)),
        Rc::new(Cell::new(0)),
        Rc::new(Cell::new(0)),
    );
    let counter = dragged.clone();
    app.global::<Chrome>()
        .on_drag(move || counter.set(counter.get() + 1));
    let counter = closed.clone();
    app.global::<Chrome>()
        .on_close(move || counter.set(counter.get() + 1));
    let counter = helped.clone();
    app.on_open_discord(move || counter.set(counter.get() + 1));

    // Discord is a pill in the bottom end corner of the radar side, not in the title bar.
    let discord = element(&app, AccessibleRole::Button, "Discord");
    assert_eq!(
        discord.accessible_description().as_deref(),
        Some("Join us on Discord")
    );
    let (x, y) = centre(&discord);
    assert!(
        x > RAIL + 320. && y > 400. && y < 600. - 96.,
        "radar side, bottom: {x} {y}"
    );
    click(&app, x, y);
    assert_eq!((helped.get(), dragged.get()), (1, 0));
    assert!(elements(&app, AccessibleRole::Button, "Back").is_empty());

    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Close"));
    click(&app, x, y);
    assert_eq!((closed.get(), dragged.get()), (1, 0));

    // Empty title bar and empty rail space: a left press starts a drag.
    click(&app, 300., 16.);
    assert_eq!(dragged.get(), 1);
    click(&app, RAIL / 2., 330.);
    assert_eq!(dragged.get(), 2);

    // Options is a tile at the bottom of the rail; it is the current one while Options is open.
    let options = element(&app, AccessibleRole::Tab, "Options");
    assert_eq!(options.accessible_item_selected(), Some(false));
    let (x, y) = centre(&options);
    assert!(
        x < RAIL && y > 600. - 80.,
        "at the bottom of the rail: {x} {y}"
    );
    click(&app, x, y);
    assert_eq!(app.get_launcher_view(), 1);
    assert_eq!(
        element(&app, AccessibleRole::Tab, "Options").accessible_item_selected(),
        Some(true)
    );
    assert_eq!(
        element(&app, AccessibleRole::Tab, "Zero Hour").accessible_item_selected(),
        Some(false),
        "no game is current while Options is open"
    );
}

#[test]
fn the_tab_bar_exists_only_with_more_than_one_page() {
    let app = home();
    assert!(
        elements(&app, AccessibleRole::Tab, "Play").is_empty(),
        "patch notes are off: one page, no tab bar"
    );

    app.set_patch_notes_enabled(true);
    app.set_patch_notes_available(true);
    slint::platform::update_timers_and_animations();
    let play = element(&app, AccessibleRole::Tab, "Play");
    let notes = element(&app, AccessibleRole::Tab, "Patch notes");
    let (play_at, notes_at) = (play.absolute_position(), notes.absolute_position());
    assert_eq!(
        play_at.x,
        RAIL + 28.,
        "start-aligned on the gutter beside the rail"
    );
    assert!(notes_at.x > play_at.x + play.size().width);
    assert!(play_at.y >= 32., "below the title bar");

    // Mirrored: the tabs start at the right gutter.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let play = element(&app, AccessibleRole::Tab, "Play");
    assert_eq!(
        play.absolute_position().x + play.size().width,
        960. - RAIL - 28.
    );
    app.global::<Locale>().set_rtl(false);

    // Switching the feature off again removes the bar and the hero takes the space back.
    app.set_patch_notes_enabled(false);
    slint::platform::update_timers_and_animations();
    assert!(elements(&app, AccessibleRole::Tab, "Play").is_empty());
}

#[test]
fn the_status_rows_list_the_health_and_open_troubleshooting() {
    let app = home();
    let healthy = element(&app, AccessibleRole::Button, "Anti-cheat: Ready");
    assert_eq!(
        healthy.accessible_description().as_deref(),
        Some("Opens Troubleshooting")
    );
    element(&app, AccessibleRole::Button, "Community patch: 1.0.1");
    element(&app, AccessibleRole::Button, "Game runtime: Installed");

    app.set_anticheat_value("Not installed".into());
    app.set_anticheat_warn(true);
    app.set_patch_value("Missing \u{b7} repair".into());
    app.set_patch_warn(true);
    slint::platform::update_timers_and_animations();
    // The three rows are on the start side, one under the other, inside the 320 px panel.
    let rows: Vec<ElementHandle> = [
        "Anti-cheat: Not installed",
        "Community patch: Missing \u{b7} repair",
        "Game runtime: Installed",
    ]
    .iter()
    .map(|label| element(&app, AccessibleRole::Button, label))
    .collect();
    let mut bottom = 0.;
    for row in &rows {
        let (at, size) = (row.absolute_position(), row.size());
        assert!(
            at.x >= RAIL && at.x + size.width <= RAIL + 320.,
            "inside the panel: {at:?} {size:?}"
        );
        assert!(at.y >= bottom && at.y + size.height <= 600. - 96.);
        bottom = at.y + size.height;
    }

    // A click (or the accessible action: Space and Enter go through the same callback) opens
    // Options > Troubleshooting.
    let (x, y) = centre(&rows[1]);
    click(&app, x, y);
    assert_eq!((app.get_launcher_view(), app.get_options_tab()), (1, 5));
    app.set_launcher_view(0);
    slint::platform::update_timers_and_animations();
    element(&app, AccessibleRole::Button, "Game runtime: Installed")
        .invoke_accessible_default_action();
    assert_eq!((app.get_launcher_view(), app.get_options_tab()), (1, 5));

    // While the game runs or an update installs, Options is off and so are the rows.
    app.set_launcher_view(0);
    app.set_options_enabled(false);
    slint::platform::update_timers_and_animations();
    let row = element(&app, AccessibleRole::Button, "Anti-cheat: Not installed");
    assert_eq!(row.accessible_enabled(), Some(false));
    let (x, y) = centre(&row);
    click(&app, x, y);
    assert_eq!(app.get_launcher_view(), 0);
}

#[test]
fn the_panel_moves_to_the_end_side_in_a_right_to_left_language() {
    let app = home();
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let row = element(&app, AccessibleRole::Button, "Anti-cheat: Ready");
    let (at, size) = (row.absolute_position(), row.size());
    assert!(
        at.x >= 960. - RAIL - 320. && at.x + size.width <= 960. - RAIL,
        "{at:?} {size:?}"
    );
    // The title bar controls stay in the top-right corner.
    assert_eq!(
        element(&app, AccessibleRole::Button, "Close")
            .absolute_position()
            .x,
        914.
    );
}

#[test]
fn the_notice_button_calls_back() {
    let app = home();
    let presses = Rc::new(Cell::new(0));
    let counter = presses.clone();
    app.on_notice_action(move || counter.set(counter.get() + 1));
    // No notice: nothing is shown in the area.
    assert!(elements(&app, AccessibleRole::Button, "Repair").is_empty());

    app.set_notice_tone("danger".into());
    app.set_notice_icon("alert".into());
    app.set_notice_title("Anti-cheat launcher missing".into());
    app.set_notice_body("EAC_LaunchGeneralsOnline.exe was not found in the game folder.".into());
    app.set_notice_action_text("Repair".into());
    slint::platform::update_timers_and_animations();
    let button = element(&app, AccessibleRole::Button, "Repair");
    let (at, size) = (button.absolute_position(), button.size());
    assert!(
        at.x >= RAIL + 28. && at.x + size.width <= RAIL + 320.,
        "{at:?} {size:?}"
    );
    let (x, y) = centre(&button);
    click(&app, x, y);
    assert_eq!(presses.get(), 1);

    // Disabled: the button does not call back.
    app.set_notice_action_enabled(false);
    slint::platform::update_timers_and_animations();
    click(&app, x, y);
    assert_eq!(presses.get(), 1);
}

#[test]
fn the_test_data_folder_sits_at_the_bottom_of_the_panel_and_wraps() {
    let app = home();
    app.set_storage_note(
        "Test data folder: C:\\Temp\\a-rather-long-folder-name-that-does-not-fit-on-one-line\\x"
            .into(),
    );
    slint::platform::update_timers_and_animations();
    let note = ElementQuery::from_root(&app)
        .match_predicate(|e| {
            e.accessible_label()
                .is_some_and(|l| l.starts_with("Test data folder"))
        })
        .find_all();
    let note = note.first().expect("the sandbox note is shown");
    let (at, size) = (note.absolute_position(), note.size());
    assert_eq!(at.x, RAIL + 28., "start gutter");
    assert!(at.x + size.width <= RAIL + 320. - 24., "inside the panel");
    assert!(
        size.height > 20.,
        "wrapped onto more than one line: {size:?}"
    );
    assert_eq!(
        at.y + size.height,
        600. - 96. - 14.,
        "14 px above the play bar"
    );
}

#[test]
fn the_game_rail_switches_between_zero_hour_and_generals() {
    let app = home();
    let zero_hour = element(&app, AccessibleRole::Tab, "Zero Hour");
    let generals = element(&app, AccessibleRole::Tab, "Generals");
    for tile in [&zero_hour, &generals] {
        let (at, size) = (tile.absolute_position(), tile.size());
        assert!(
            at.x >= 0. && at.x + size.width <= RAIL && at.y >= 32.,
            "in the rail: {at:?}"
        );
    }
    assert_eq!(zero_hour.accessible_item_selected(), Some(true));
    assert_eq!(generals.accessible_item_selected(), Some(false));
    assert_eq!(
        generals.accessible_description().as_deref(),
        Some("Command & Conquer Generals (coming soon)")
    );

    // Every change of game is reported once (main saves it in launcher-ui.json).
    let changes = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = changes.clone();
    app.on_game_changed(move |index| log.borrow_mut().push(index));

    // Generals is not supported yet: no status, no channel picker, a disabled "Coming soon".
    let (x, y) = centre(&generals);
    click(&app, x, y);
    click(&app, x, y);
    assert_eq!(app.get_game(), 1);
    assert_eq!(
        *changes.borrow(),
        [1],
        "selecting the current game again changes nothing"
    );
    assert!(elements(&app, AccessibleRole::Button, "Anti-cheat: Ready").is_empty());
    assert!(
        ElementQuery::from_root(&app)
            .match_predicate(|e| e
                .accessible_label()
                .is_some_and(|l| l.starts_with("Live client")))
            .find_all()
            .is_empty(),
        "no channel picker"
    );
    let soon: Vec<ElementHandle> = ElementQuery::from_root(&app)
        .match_accessible_role(AccessibleRole::Button)
        .match_predicate(|e| {
            e.accessible_label()
                .is_some_and(|l| l.eq_ignore_ascii_case("Coming soon"))
        })
        .find_all();
    assert_eq!(soon.len(), 1, "the primary button says Coming soon");
    assert_eq!(soon[0].accessible_enabled(), Some(false));
    let played = Rc::new(Cell::new(0));
    let counter = played.clone();
    app.on_play(move || counter.set(counter.get() + 1));
    let (x, y) = centre(&soon[0]);
    click(&app, x, y);
    assert_eq!(played.get(), 0, "nothing starts for Generals");

    // "Go to Zero Hour" returns, and the Zero Hour home is back.
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Go to Zero Hour"));
    click(&app, x, y);
    assert_eq!(app.get_game(), 0);
    element(&app, AccessibleRole::Button, "Anti-cheat: Ready");

    // Choosing a game from Options goes back to the home.
    app.set_launcher_view(1);
    slint::platform::update_timers_and_animations();
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Generals"));
    click(&app, x, y);
    assert_eq!((app.get_game(), app.get_launcher_view()), (1, 0));

    // Right to left: the rail is at the right edge, under the title bar.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let tile = element(&app, AccessibleRole::Tab, "Zero Hour");
    let at = tile.absolute_position();
    assert!(at.x >= 960. - RAIL && at.y >= 32., "{at:?}");
}

#[test]
fn the_rail_replaces_back_and_asks_about_unapplied_changes() {
    let app = home();
    app.set_launcher_view(1);
    slint::platform::update_timers_and_animations();
    assert!(
        elements(&app, AccessibleRole::Button, "Back").is_empty(),
        "no Back button: the rail is the navigation"
    );

    // No brand mark in the rail (the van is in the radar): the games start at the top of the rail,
    // and the current game's tile returns to its home.
    assert!(elements(&app, AccessibleRole::Button, "Home").is_empty());
    let tile = element(&app, AccessibleRole::Tab, "Zero Hour");
    let (x, y) = centre(&tile);
    assert!(x < RAIL && y < 32. + 64., "top of the rail: {x} {y}");
    click(&app, x, y);
    assert_eq!(app.get_launcher_view(), 0);

    // With unapplied changes a game tile asks first (the Options bar shows the question).
    app.set_launcher_view(1);
    app.global::<Prefs>().set_has_changes(true);
    slint::platform::update_timers_and_animations();
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Zero Hour"));
    click(&app, x, y);
    assert_eq!((app.get_launcher_view(), app.get_options_prompt()), (1, 1));
    app.global::<Prefs>().set_has_changes(false);
}

/// Texts currently shown whose label is `label` (the tooltip's are plain texts).
fn texts_labelled(app: &App, label: &str) -> Vec<ElementHandle> {
    let wanted = label.to_owned();
    ElementQuery::from_root(app)
        .match_accessible_role(AccessibleRole::Text)
        .match_predicate(move |e| e.accessible_label().is_some_and(|l| l == wanted))
        .find_all()
}

#[test]
fn the_rail_shows_names_as_tooltips_on_hover_only() {
    let app = home();
    // No labels under the tiles.
    for name in ["Zero Hour", "Generals", "Options"] {
        assert!(
            texts_labelled(&app, name).is_empty(),
            "{name} is not written in the rail"
        );
    }

    // Hovering Generals shows its name and "Coming soon" beside the rail, centred on the tile.
    let tile = element(&app, AccessibleRole::Tab, "Generals");
    let (x, y) = centre(&tile);
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(x, y),
    });
    slint::platform::update_timers_and_animations();
    let name = texts_labelled(&app, "Generals");
    let detail = texts_labelled(&app, "Coming soon");
    assert_eq!((name.len(), detail.len()), (1, 1), "the tooltip is shown");
    let at = name[0].absolute_position();
    assert!(at.x > RAIL && at.x < RAIL + 40., "beside the rail: {at:?}");
    assert!(
        (at.y - y).abs() < 24.,
        "next to the tile: {at:?}, tile centre {y}"
    );

    // Leaving the tile hides it.
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(500., 300.),
    });
    slint::platform::update_timers_and_animations();
    assert!(texts_labelled(&app, "Generals").is_empty());

    // Right to left: the tooltip is on the rail's left.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Zero Hour"));
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(x, y),
    });
    slint::platform::update_timers_and_animations();
    let name = texts_labelled(&app, "Zero Hour");
    assert_eq!(name.len(), 1);
    let (at, size) = (name[0].absolute_position(), name[0].size());
    assert!(
        at.x + size.width < 960. - RAIL,
        "left of the rail: {at:?} {size:?}"
    );
}
