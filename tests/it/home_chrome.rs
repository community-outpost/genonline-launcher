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
    app.window().set_size(slint::LogicalSize::new(1120., 700.));
    app.set_stage(4);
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
    for (button, x) in [(&minimise, 1028.), (&close, 1074.)] {
        let (at, size) = (button.absolute_position(), button.size());
        assert_eq!((at.x, at.y), (x, 0.), "flush with the top of the window");
        assert_eq!((size.width, size.height), (46., 32.));
    }

    // Right-to-left keeps the controls in the top-right corner.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let close = element(&app, AccessibleRole::Button, "Close");
    assert_eq!(close.absolute_position().x, 1074.);
}

#[test]
fn the_title_bar_names_the_window_in_its_centre() {
    let app = home();
    let texts: Vec<ElementHandle> = texts_labelled(&app, "Generals Online Launcher");
    let title = texts.first().expect("the title is in the title bar");
    let (at, size) = (title.absolute_position(), title.size());
    assert!(
        at.y >= 0. && at.y + size.height <= 32.,
        "in the title bar: {at:?} {size:?}"
    );
    // The mark (16 px) and an 8 px gap come first; the pair is centred, as in setup.
    assert!(
        (at.x - 24. + (size.width + 24.) / 2. - 560.).abs() < 1.,
        "centred in the window with the mark: {at:?} {size:?}"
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

    // Discord is a pill in the top end corner of the radar side, under the title bar.
    let discord = element(&app, AccessibleRole::Button, "Discord");
    assert_eq!(
        discord.accessible_description().as_deref(),
        Some("Join us on Discord")
    );
    let (x, y) = centre(&discord);
    assert!(
        x > RAIL + 320. && y > 32. && y < 80.,
        "radar side, top: {x} {y}"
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
        x < RAIL && y > 700. - 80.,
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
        "patch notes are off: one page, no tabs"
    );

    app.set_patch_notes_enabled(true);
    app.set_patch_notes_available(true);
    slint::platform::update_timers_and_animations();
    let play = element(&app, AccessibleRole::Tab, "Play");
    let notes = element(&app, AccessibleRole::Tab, "Patch notes");
    assert_eq!(play.accessible_item_selected(), Some(true));
    let (play_at, notes_at) = (play.absolute_position(), notes.absolute_position());
    // A pill centred on the hero's top edge, Play first.
    let centre_x = (play_at.x + notes_at.x + notes.size().width) / 2.;
    assert!(
        (centre_x - (RAIL + (1120. - RAIL) / 2.)).abs() < 4.,
        "centred on the hero: {centre_x}"
    );
    assert!(notes_at.x > play_at.x);
    assert!(
        play_at.y >= 32. && play_at.y < 32. + 56.,
        "on the hero's top edge: {play_at:?}"
    );

    // Mirrored: Play is the rightmost tab.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let play = element(&app, AccessibleRole::Tab, "Play");
    let notes = element(&app, AccessibleRole::Tab, "Patch notes");
    assert!(play.absolute_position().x > notes.absolute_position().x);
    app.global::<Locale>().set_rtl(false);

    // Switching the feature off again removes the tabs.
    app.set_patch_notes_enabled(false);
    slint::platform::update_timers_and_animations();
    assert!(elements(&app, AccessibleRole::Tab, "Play").is_empty());
}

#[test]
fn the_header_names_the_game_and_has_no_version_line() {
    let app = home();
    app.set_has_test_client(true);
    app.set_release_text("240117".into());
    app.set_test_release_text("2026.11.0 rc.1 (build 10)".into());
    for channel in [0, 1] {
        app.set_channel(channel);
        slint::platform::update_timers_and_animations();
        assert!(
            !elements(&app, AccessibleRole::Text, "ZERO HOUR").is_empty(),
            "the game name is there"
        );
        for line in [
            "Version 240117",
            "Version 2026.11.0 rc.1 (build 10)",
            "Version 2026.11.0 rc.1 (build 10) · Test",
            "Version 240117 · Test",
            "Not installed",
        ] {
            assert!(
                elements(&app, AccessibleRole::Text, line).is_empty(),
                "channel {channel}: the header shows {line:?}"
            );
        }
    }
}

#[test]
fn the_client_selector_sits_above_play_and_opens_the_client_menu() {
    let app = home();
    // Without a test client there is nothing to choose: no selector, the version line says it.
    app.set_has_test_client(false);
    app.set_release_text("240117".into());
    app.set_test_release_text("2026.11.0 rc.1 (build 10)".into());
    app.set_test_release_full("2026.11.0-rc.1-10-gbefb25f5f9-signed".into());
    slint::platform::update_timers_and_animations();
    assert!(elements(&app, AccessibleRole::Button, "Game client").is_empty());

    // With a test client it sits 8 px above Play, opens the menu upward, and picking Test
    // switches and closes it.
    app.set_has_test_client(true);
    slint::platform::update_timers_and_animations();
    let selector = element(&app, AccessibleRole::Button, "Game client");
    let (at, size) = (selector.absolute_position(), selector.size());
    assert_eq!((size.width, size.height), (260., 52.));
    assert_eq!(at.x, RAIL + 28.);
    assert_eq!(at.y + size.height, 700. - 28. - 60. - 8., "8 px above Play");
    let picked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = picked.clone();
    app.on_channel_changed(move |index| log.borrow_mut().push(index));
    let selector = element(&app, AccessibleRole::Button, "Game client");
    assert_eq!(selector.accessible_enabled(), Some(true));
    let (x, y) = centre(&selector);
    click(&app, x, y);
    let test = element(&app, AccessibleRole::Button, "Test");
    assert_eq!(test.accessible_item_selected(), Some(false));
    assert!(
        test.absolute_position().y + test.size().height < at.y,
        "the menu opens upward"
    );
    let (x, y) = centre(&test);
    click(&app, x, y);
    assert_eq!(app.get_channel(), 1);
    assert_eq!(*picked.borrow(), [1]);
    assert!(
        elements(&app, AccessibleRole::Button, "Live").is_empty(),
        "closed"
    );
    assert_eq!(
        element(&app, AccessibleRole::Button, "Game client")
            .accessible_value()
            .as_deref(),
        Some("Test 2026.11.0 rc.1 (build 10)"),
        "the Test channel shows the release of its pointer, not a placeholder"
    );

    // Picking the client in use again changes nothing; a click elsewhere closes the menu.
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Game client"));
    click(&app, x, y);
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Test"));
    click(&app, x, y);
    assert_eq!(*picked.borrow(), [1]);
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Game client"));
    click(&app, x, y);
    click(&app, 700., 300.);
    assert!(elements(&app, AccessibleRole::Button, "Live").is_empty());

    // The secondary action stays visible beside Play.
    let offline = Rc::new(Cell::new(0));
    let counter = offline.clone();
    app.on_secondary_action(move || counter.set(counter.get() + 1));
    app.set_secondary_text("Play offline".into());
    app.set_secondary_enabled(true);
    slint::platform::update_timers_and_animations();
    let link = element(&app, AccessibleRole::Button, "Play offline");
    assert!(
        link.absolute_position().x > RAIL + 28. + 260.,
        "beside the button"
    );
    let (x, y) = centre(&link);
    click(&app, x, y);
    assert_eq!(offline.get(), 1);
}

#[test]
fn the_home_has_no_install_status_lines() {
    let app = home();
    // Healthy or not, the install facts are not listed on the home: a problem is the notice's
    // job (with its button), and Options > Troubleshooting has the details.
    app.set_anticheat_value("Not installed".into());
    app.set_anticheat_warn(true);
    app.set_patch_value("Missing \u{b7} repair".into());
    app.set_patch_warn(true);
    app.set_runtime_value("Missing".into());
    app.set_runtime_warn(true);
    slint::platform::update_timers_and_animations();
    for label in [
        "Anti-cheat: Not installed",
        "Community patch: Missing \u{b7} repair",
        "Game runtime: Missing",
    ] {
        assert!(
            elements(&app, AccessibleRole::Button, label).is_empty(),
            "{label}"
        );
    }
}

#[test]
fn the_panel_moves_to_the_end_side_in_a_right_to_left_language() {
    let app = home();
    app.set_has_test_client(true);
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    // The column, with the client selector, is at the right, beside the rail.
    let selector = element(&app, AccessibleRole::Button, "Game client");
    let (at, size) = (selector.absolute_position(), selector.size());
    assert_eq!(at.x + size.width, 1120. - RAIL - 28., "{at:?} {size:?}");
    // The title bar controls stay in the top-right corner.
    assert_eq!(
        element(&app, AccessibleRole::Button, "Close")
            .absolute_position()
            .x,
        1074.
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
fn the_test_data_folder_is_not_on_the_home() {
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
    assert!(note.is_empty(), "the sandbox note belongs to Options only");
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
        Some("Command & Conquer Generals")
    );

    // Every change of game is reported once (main saves it in launcher-ui.json).
    let changes = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = changes.clone();
    app.on_game_changed(move |index| log.borrow_mut().push(index));

    // Generals has its own home, like Zero Hour.
    let (x, y) = centre(&generals);
    click(&app, x, y);
    click(&app, x, y);
    assert_eq!(app.get_game(), 1);
    assert_eq!(
        *changes.borrow(),
        [1],
        "selecting the current game again changes nothing"
    );
    let coming_soon = ElementQuery::from_root(&app)
        .match_predicate(|e| {
            e.accessible_label()
                .is_some_and(|l| l.eq_ignore_ascii_case("Coming soon"))
        })
        .find_all();
    assert!(coming_soon.is_empty(), "Generals is offered");
    assert!(elements(&app, AccessibleRole::Button, "Go to Zero Hour").is_empty());

    // The Zero Hour tile returns to its home.
    let (x, y) = centre(&zero_hour);
    click(&app, x, y);
    assert_eq!(app.get_game(), 0);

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
    assert!(at.x >= 1120. - RAIL && at.y >= 32., "{at:?}");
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

/// Generals switched off (`app_state::GENERALS_ENABLED`): the rail has only the Zero Hour tile and
/// Options; where the Generals tile was, nothing reacts to the pointer.
#[test]
fn without_generals_the_rail_has_no_generals_tile() {
    let app = home();
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Generals"));
    app.set_generals_offered(false);
    slint::platform::update_timers_and_animations();
    assert!(elements(&app, AccessibleRole::Tab, "Generals").is_empty());
    element(&app, AccessibleRole::Tab, "Zero Hour");
    element(&app, AccessibleRole::Tab, "Options");
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(x, y),
    });
    slint::platform::update_timers_and_animations();
    assert!(texts_labelled(&app, "Generals").is_empty(), "no tooltip");
    assert!(texts_labelled(&app, "Coming soon").is_empty(), "no tooltip");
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

    // Hovering Generals shows its name beside the rail, centred on the tile.
    let tile = element(&app, AccessibleRole::Tab, "Generals");
    let (x, y) = centre(&tile);
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(x, y),
    });
    slint::platform::update_timers_and_animations();
    let name = texts_labelled(&app, "Generals");
    assert_eq!(name.len(), 1, "the tooltip is shown");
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
        at.x + size.width < 1120. - RAIL,
        "left of the rail: {at:?} {size:?}"
    );
}
