//! These tests drive the window chrome of the launcher home on the headless software renderer.

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{
    ComponentHandle, LogicalPosition,
    platform::{PointerEventButton, WindowEvent},
};
use std::{cell::Cell, rc::Rc};

use genonline_launcher::ui::*;

/// The game rail runs the full height at the start edge, beside the title bar.
const RAIL: f32 = 72.;
const BAR: f32 = 44.;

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

fn home() -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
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
    for (button, x) in [(&minimise, 932.), (&close, 978.)] {
        let (at, size) = (button.absolute_position(), button.size());
        assert_eq!((at.x, at.y), (x, 0.), "flush with the top of the window");
        assert_eq!((size.width, size.height), (46., BAR));
    }

    // Right-to-left keeps the controls in the top-right corner.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let close = element(&app, AccessibleRole::Button, "Close");
    assert_eq!(close.absolute_position().x, 978.);
}

#[test]
fn the_title_bar_holds_the_home_tab_and_draws_no_title() {
    let app = home();
    // The window's name is set for the taskbar and Alt+Tab, but not drawn.
    assert!(texts_labelled(&app, "Generals Online Launcher").is_empty());
    assert!(texts_labelled(&app, "Generals Online").is_empty());
    let play = element(&app, AccessibleRole::Tab, "Home");
    assert_eq!(play.accessible_item_selected(), Some(true));
    let (at, size) = (play.absolute_position(), play.size());
    assert!(
        at.x >= RAIL && at.y >= 0. && at.y + size.height <= BAR,
        "in the title bar, beside the rail: {at:?} {size:?}"
    );
    assert_eq!(size.height, BAR, "the tab is as high as the bar");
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
        x > RAIL + 412. && y > BAR && y < 90.,
        "radar side, top: {x} {y}"
    );
    click(&app, x, y);
    assert_eq!((helped.get(), dragged.get()), (1, 0));
    assert!(elements(&app, AccessibleRole::Button, "Back").is_empty());

    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Close"));
    click(&app, x, y);
    assert_eq!((closed.get(), dragged.get()), (1, 0));

    // A tab never starts a drag.
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Home"));
    click(&app, x, y);
    assert_eq!(dragged.get(), 0, "a click on a tab is a click");

    // Empty title bar and empty rail space: a left press starts a drag.
    click(&app, 600., 22.);
    assert_eq!(dragged.get(), 1);
    click(&app, RAIL / 2., 330.);
    assert_eq!(dragged.get(), 2);

    // Options is the current tile while Options is open.
    let options = element(&app, AccessibleRole::Tab, "Options");
    assert_eq!(options.accessible_item_selected(), Some(false));
    let (x, y) = centre(&options);
    assert!(
        x < RAIL && y > 576. - 80.,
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
    // The page tabs belong to the home: Options does not show them.
    assert!(elements(&app, AccessibleRole::Tab, "Home").is_empty());
    assert!(elements(&app, AccessibleRole::TabList, "Pages").is_empty());
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Zero Hour"));
    click(&app, x, y);
    assert_eq!(app.get_launcher_view(), 0);
    assert_eq!(elements(&app, AccessibleRole::Tab, "Home").len(), 1);
}

#[test]
fn the_page_tabs_are_home_maps_and_replays() {
    let app = home();
    for patch_notes in [false, true] {
        app.set_patch_notes_enabled(patch_notes);
        app.set_patch_notes_available(patch_notes);
        slint::platform::update_timers_and_animations();
        for label in ["Home", "Maps", "Replays"] {
            assert_eq!(
                elements(&app, AccessibleRole::Tab, label).len(),
                1,
                "{label}, patch notes {patch_notes}"
            );
        }
        // No dead tabs: the old Mods, Playsets, Play and Workbench tabs are gone.
        for label in ["Mods", "Playsets", "Play", "Workbench"] {
            assert!(
                elements(&app, AccessibleRole::Tab, label).is_empty(),
                "{label}"
            );
        }
    }
    // In reading order, and each one opens its page.
    let x = |label: &str| {
        element(&app, AccessibleRole::Tab, label)
            .absolute_position()
            .x
    };
    assert!(x("Home") < x("Maps") && x("Maps") < x("Replays"));
    for (label, view) in [("Maps", 3), ("Replays", 2), ("Home", 0)] {
        let (cx, cy) = centre(&element(&app, AccessibleRole::Tab, label));
        click(&app, cx, cy);
        assert_eq!(app.get_launcher_view(), view, "{label}");
        assert_eq!(
            element(&app, AccessibleRole::Tab, label).accessible_item_selected(),
            Some(true),
            "{label}"
        );
    }

    // Right to left: the tabs sit at the start edge, left of the window controls.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let minimise = element(&app, AccessibleRole::Button, "Minimise");
    for label in ["Home", "Maps", "Replays"] {
        let tab = element(&app, AccessibleRole::Tab, label);
        assert!(
            tab.absolute_position().x + tab.size().width <= minimise.absolute_position().x,
            "{label} left of the controls"
        );
    }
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
fn the_game_version_dropdown_sits_above_play_and_opens_the_client_menu() {
    let app = home();
    // Without a test client there is nothing to choose, so the selector shows the version with no chevron and nothing to click.
    app.set_has_test_client(false);
    app.set_release_text("240117".into());
    app.set_test_release_text("2026.11.0 rc.1 (build 10)".into());
    app.set_test_release_full("2026.11.0-rc.1-10-gbefb25f5f9-signed".into());
    slint::platform::update_timers_and_animations();
    assert_eq!(
        element(&app, AccessibleRole::Button, "Game version").accessible_enabled(),
        Some(false)
    );

    app.set_has_test_client(true);
    slint::platform::update_timers_and_animations();
    let selector = element(&app, AccessibleRole::Button, "Game version");
    let (at, size) = (selector.absolute_position(), selector.size());
    assert_eq!((size.width, size.height), (300., 32.));
    // Centred over Play under the radar: both are 300 px wide on the 540 px radar side.
    assert_eq!(at.x, RAIL + 412. + (540. - 300.) / 2.);
    assert_eq!(
        at.y + size.height,
        576. - 80. - 52. - 8.,
        "8 px over the 52 px Play button, which sits 80 px over the bottom edge"
    );
    let picked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = picked.clone();
    app.on_channel_changed(move |index| log.borrow_mut().push(index));
    let selector = element(&app, AccessibleRole::Button, "Game version");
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
        element(&app, AccessibleRole::Button, "Game version")
            .accessible_value()
            .as_deref(),
        Some("Test \u{b7} 2026.11.0 rc.1 (build 10)"),
        "the Test channel shows the release of its pointer, not a placeholder"
    );

    // Picking the client in use again changes nothing, and a click elsewhere closes the menu.
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Game version"));
    click(&app, x, y);
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Test"));
    click(&app, x, y);
    assert_eq!(*picked.borrow(), [1]);
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Game version"));
    click(&app, x, y);
    click(&app, 700., 300.);
    assert!(elements(&app, AccessibleRole::Button, "Live").is_empty());

    // The link at the end of the line stays visible under the buttons.
    let offline = Rc::new(Cell::new(0));
    let counter = offline.clone();
    app.on_status_link(move || counter.set(counter.get() + 1));
    app.set_status_line("Update available \u{b7} 179.2 MB".into());
    app.set_status_link_text("Play offline".into());
    app.set_status_link_enabled(true);
    slint::platform::update_timers_and_animations();
    let link = element(&app, AccessibleRole::Button, "Play offline");
    assert!(
        link.absolute_position().y > at.y + size.height,
        "under the buttons"
    );
    let (x, y) = centre(&link);
    click(&app, x, y);
    assert_eq!(offline.get(), 1);
}

/// The home keeps the patch notes to itself and says nothing of the add-ons, which have a tab.
#[test]
fn the_home_leaves_the_add_ons_to_their_tab() {
    let app = home();
    assert!(texts_labelled(&app, "Playset").is_empty());
    assert!(texts_labelled(&app, "No add-ons on").is_empty());
    app.set_patch_notes_enabled(true);
    app.set_patch_notes_available(true);
    slint::platform::update_timers_and_animations();
    assert_eq!(texts_labelled(&app, "Patch notes").len(), 1);
    assert_eq!(
        element(&app, AccessibleRole::Tab, "Add-ons").accessible_item_selected(),
        Some(false)
    );
}

/// Each item of the Add-ons page is a switch that is on while the game loads it. The switch
/// only reports the click and follows what is saved. A locked item says "Always on" and has no
/// switch.
#[test]
fn the_add_ons_tab_turns_items_on_and_off_with_switches() {
    use slint::{ModelRc, VecModel};
    let app = home();
    // Your mods and Community mods come first, so the official rows need a taller window.
    app.window().set_size(slint::LogicalSize::new(1024., 800.));
    let page = app.global::<Workbench>();
    let row = |name: &str, installed: bool, locked: bool| WorkbenchRow {
        name: name.into(),
        kind: "addon".into(),
        title: name.to_uppercase().into(),
        installed,
        locked,
        ..Default::default()
    };
    page.set_rows(ModelRc::new(VecModel::from(vec![
        row("on", true, false),
        row("off", false, false),
        row("core", true, true),
    ])));
    let toggled = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = toggled.clone();
    page.on_toggle(move |name| log.borrow_mut().push(name.to_string()));
    app.set_launcher_view(6);
    slint::platform::update_timers_and_animations();
    for label in ["Install", "Remove"] {
        assert!(
            elements(&app, AccessibleRole::Button, label).is_empty(),
            "{label}"
        );
    }
    let on = element(&app, AccessibleRole::Switch, "ON");
    assert_eq!(on.accessible_checked(), Some(true));
    let off = element(&app, AccessibleRole::Switch, "OFF");
    assert_eq!(off.accessible_checked(), Some(false));
    assert!(elements(&app, AccessibleRole::Switch, "CORE").is_empty());
    assert_eq!(texts_labelled(&app, "Always on").len(), 1);
    let (x, y) = centre(&off);
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    assert_eq!(*toggled.borrow(), ["off"]);
    assert_eq!(
        element(&app, AccessibleRole::Switch, "OFF").accessible_checked(),
        Some(false),
        "the switch follows the playset, not the click"
    );
}

#[test]
fn the_home_has_no_install_status_lines() {
    let app = home();
    // The install facts are not listed on the home, because a problem turns the Play button into its fix and Options > Troubleshooting has the details.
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
    // The radar side with the selector and Play is at the left in a right-to-left layout.
    let selector = element(&app, AccessibleRole::Button, "Game version");
    let (at, size) = (selector.absolute_position(), selector.size());
    assert_eq!(at.x, (540. - 300.) / 2., "{at:?} {size:?}");
    let name = texts_labelled(&app, "ZERO HOUR");
    assert!(
        name[0].absolute_position().x > 1024. - RAIL - 412.,
        "the name starts at the right"
    );
    assert_eq!(
        element(&app, AccessibleRole::Button, "Close")
            .absolute_position()
            .x,
        978.
    );
}

#[test]
fn the_line_under_play_is_the_only_status_and_its_link_calls_back() {
    let app = home();
    let presses = Rc::new(Cell::new(0));
    let counter = presses.clone();
    app.on_status_link(move || counter.set(counter.get() + 1));
    // No link: only the line.
    app.set_play_text("Play".into());
    app.set_status_line("Launch failed: the anti-cheat service did not start".into());
    app.set_status_tone("danger".into());
    slint::platform::update_timers_and_animations();
    assert!(elements(&app, AccessibleRole::Button, "Repair").is_empty());

    app.set_status_link_text("Repair".into());
    app.set_status_link_enabled(true);
    slint::platform::update_timers_and_animations();
    let play = element(&app, AccessibleRole::Button, "Play");
    let link = element(&app, AccessibleRole::Button, "Repair");
    let (at, size) = (link.absolute_position(), link.size());
    assert!(
        at.y > play.absolute_position().y + play.size().height,
        "under Play: {at:?} {size:?}"
    );
    let (x, y) = centre(&link);
    click(&app, x, y);
    assert_eq!(presses.get(), 1);

    app.set_status_link_enabled(false);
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
            at.x >= 0. && at.x + size.width <= RAIL && at.y >= 0.,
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

    let (x, y) = centre(&zero_hour);
    click(&app, x, y);
    assert_eq!(app.get_game(), 0);

    app.set_launcher_view(1);
    slint::platform::update_timers_and_animations();
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Generals"));
    click(&app, x, y);
    assert_eq!((app.get_game(), app.get_launcher_view()), (1, 0));

    // In right-to-left, the rail sits at the right edge under the title bar.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let tile = element(&app, AccessibleRole::Tab, "Zero Hour");
    let at = tile.absolute_position();
    assert!(at.x >= 1024. - RAIL && at.y >= BAR, "{at:?}");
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

    // The van at the top of the rail is a picture, not a button.
    assert!(elements(&app, AccessibleRole::Button, "Home").is_empty());
    let tile = element(&app, AccessibleRole::Tab, "Zero Hour");
    let (x, y) = centre(&tile);
    assert!(
        x < RAIL && y > 60. && y < 160.,
        "top of the rail, under the van: {x} {y}"
    );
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

#[test]
fn options_and_tasks_close_when_clicked_again() {
    let app = home();
    let press = |label: &str| {
        let (x, y) = centre(&element(&app, AccessibleRole::Tab, label));
        click(&app, x, y);
    };
    // Opened from Maps, Options again returns to Maps.
    app.set_launcher_view(3);
    slint::platform::update_timers_and_animations();
    press("Options");
    assert_eq!(app.get_launcher_view(), 1);
    press("Options");
    assert_eq!(app.get_launcher_view(), 3);

    // With unapplied changes it asks first, and "Discard and leave" returns to Maps too.
    press("Options");
    app.global::<Prefs>().set_has_changes(true);
    slint::platform::update_timers_and_animations();
    press("Options");
    assert_eq!((app.get_launcher_view(), app.get_options_prompt()), (1, 1));
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Discard and leave"));
    click(&app, x, y);
    assert_eq!(app.get_launcher_view(), 3);
    app.global::<Prefs>().set_has_changes(false);

    press("Options");
    press("Zero Hour");
    assert_eq!(app.get_launcher_view(), 0);

    // Tasks shows only while background work runs.
    assert!(elements(&app, AccessibleRole::Button, "Tasks").is_empty());
    app.set_tasks_progress(0.25);
    slint::platform::update_timers_and_animations();
    press("Tasks");
    assert!(app.get_tasks_open());
    press("Tasks");
    assert!(!app.get_tasks_open());
}

/// Returns the shown texts labelled `label`, which includes tooltips because they are plain texts.
fn texts_labelled(app: &App, label: &str) -> Vec<ElementHandle> {
    let wanted = label.to_owned();
    ElementQuery::from_root(app)
        .match_accessible_role(AccessibleRole::Text)
        .match_predicate(move |e| e.accessible_label().is_some_and(|l| l == wanted))
        .find_all()
}

/// A tab label keeps its weight when chosen: only its colour and the bar change, so switching
/// tabs never redraws a label wider or narrower.
#[test]
fn choosing_a_tab_keeps_its_label_the_same_width() {
    let app = home();
    let labels = [("Home", 0), ("Maps", 3), ("Replays", 2)];
    let width = |app: &App, label: &str| -> f32 {
        let tab = element(app, AccessibleRole::Tab, label);
        texts_labelled(app, label)
            .into_iter()
            .find(|t| {
                let (at, of) = (t.absolute_position(), tab.absolute_position());
                at.x >= of.x && at.x < of.x + tab.size().width
            })
            .unwrap_or_else(|| panic!("no label in the {label} tab"))
            .size()
            .width
    };
    let idle: Vec<f32> = labels
        .iter()
        .map(|(label, view)| {
            app.set_launcher_view(if *view == 0 { 2 } else { 0 });
            slint::platform::update_timers_and_animations();
            width(&app, label)
        })
        .collect();
    for ((label, view), idle) in labels.iter().zip(idle) {
        app.set_launcher_view(*view);
        slint::platform::update_timers_and_animations();
        assert_eq!(width(&app, label), idle, "{label} chosen");
    }
    app.set_launcher_view(0);
}

#[test]
fn switching_the_page_tabs_moves_only_the_bar() {
    let app = home();
    let labels = ["Home", "Maps", "Replays"];
    let places = |app: &App| -> Vec<(f32, f32)> {
        labels
            .iter()
            .map(|label| {
                let tab = element(app, AccessibleRole::Tab, label);
                let text = texts_labelled(app, label)
                    .into_iter()
                    .find(|t| {
                        let (at, size) = (t.absolute_position(), tab.absolute_position());
                        at.x >= size.x && at.x < size.x + tab.size().width
                    })
                    .unwrap_or_else(|| panic!("no label in the {label} tab"));
                (tab.absolute_position().x, text.absolute_position().x)
            })
            .collect()
    };
    let before = places(&app);
    for (label, view) in [("Maps", 3), ("Replays", 2), ("Home", 0)] {
        let (x, y) = centre(&element(&app, AccessibleRole::Tab, label));
        click(&app, x, y);
        assert_eq!(app.get_launcher_view(), view);
        assert_eq!(places(&app), before, "after choosing {label}");
    }
}

#[test]
fn maps_of_the_player_can_be_deleted_and_both_pages_add_files() {
    use slint::{ModelRc, VecModel};
    let app = home();
    let library = app.global::<Library>();
    let map = |title: &str, can_delete: bool| LibraryRow {
        title: title.into(),
        can_delete,
        ..Default::default()
    };
    library.set_maps(ModelRc::new(VecModel::from(vec![
        map("Alpine Assault", false),
        map("Mine", true),
    ])));
    library.set_maps_total(2);
    library.set_maps_state(2);
    let (deleted, added) = (Rc::new(Cell::new(-1)), Rc::new(Cell::new(-1)));
    let seen = deleted.clone();
    library.on_delete_map(move |index| seen.set(index));
    let seen = added.clone();
    library.on_add(move |page| seen.set(page));
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Maps"));
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    // Only the player's map offers Delete, and it asks first.
    let deletes = elements(&app, AccessibleRole::Button, "Delete");
    assert_eq!(deletes.len(), 1);
    let (x, y) = centre(&deletes[0]);
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    assert_eq!(deleted.get(), -1);
    let confirm = elements(&app, AccessibleRole::Button, "Delete");
    let (x, y) = centre(confirm.last().unwrap());
    click(&app, x, y);
    assert_eq!(deleted.get(), 1);
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Import maps"));
    click(&app, x, y);
    assert_eq!(added.get(), 1);
    // Files dragged over the window: the list says where they go.
    library.set_dropping(true);
    slint::platform::update_timers_and_animations();
    assert_eq!(
        texts_labelled(&app, "Drop replays or maps to add them").len(),
        1
    );
    library.set_dropping(false);
}

#[test]
fn the_filters_of_each_page_ask_for_their_rows_and_stay_for_the_session() {
    let app = home();
    let library = app.global::<Library>();
    let asked = Rc::new(Cell::new(-1));
    let seen = asked.clone();
    library.on_filter(move |page| seen.set(page));
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Replays"));
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    // The client filter opens its list 4 px below, where the second row is 5 + 38 + 19 px down.
    let select = ElementQuery::from_root(&app)
        .match_inherits("Select")
        .find_all()
        .into_iter()
        .find(|select| {
            select
                .query_descendants()
                .match_predicate(|e| e.accessible_label().is_some_and(|l| l == "Any version"))
                .find_first()
                .is_some()
        })
        .expect("the client filter");
    let (at, size) = (select.absolute_position(), select.size());
    click(&app, at.x + size.width / 2., at.y + size.height / 2.);
    slint::platform::update_timers_and_animations();
    click(&app, at.x + size.width / 2., at.y + size.height + 4. + 62.);
    assert_eq!(asked.get(), 0);
    assert!(library.get_replays_playable());
    // The header counts what passes of what there is.
    library.set_replays_total(5);
    library.set_replays_state(2);
    slint::platform::update_timers_and_animations();
    assert_eq!(texts_labelled(&app, "0 of 5").len(), 1);
    // Leaving the page keeps the choice, because Maps has its own filters.
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Maps"));
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    assert!(texts_labelled(&app, "Plays here").is_empty());
    assert!(library.get_replays_playable());
}

#[test]
fn the_replays_and_maps_lists_scroll_and_show_a_scroll_bar() {
    use slint::{ModelRc, VecModel};
    let app = home();
    let library = app.global::<Library>();
    let rows: Vec<LibraryRow> = (0..30)
        .map(|n| LibraryRow {
            title: format!("Replay {n}").into(),
            detail: "Alice, Bob".into(),
            is_replay: true,
            ..Default::default()
        })
        .collect();
    library.set_replays(ModelRc::new(VecModel::from(rows.clone())));
    library.set_maps(ModelRc::new(VecModel::from(rows)));
    library.set_replays_state(2);
    library.set_maps_state(2);
    for (tab, page) in [("Replays", 0), ("Maps", 1)] {
        let (x, y) = centre(&element(&app, AccessibleRole::Tab, tab));
        click(&app, x, y);
        slint::platform::update_timers_and_animations();
        assert_eq!(
            ElementQuery::from_root(&app)
                .match_id("ScrollBar::track")
                .find_all()
                .len(),
            1,
            "{tab}: a scroll bar while the list overflows"
        );
        // The probe stays on screen while the list scrolls: a row of the replays, a card of the
        // maps grid's second row.
        let probe = if page == 0 { "Replay 3" } else { "Replay 4" };
        let first = || {
            element(&app, AccessibleRole::ListItem, probe)
                .absolute_position()
                .y
        };
        let top = first();
        let position = LogicalPosition::new(600., 400.);
        app.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y: -240.,
        });
        slint::platform::update_timers_and_animations();
        assert!(
            first() < top - 100.,
            "{tab}: the wheel scrolls the list ({top} to {})",
            first()
        );
        // Middle button autoscroll is driven by the window hook.
        let autoscroll = app.global::<Autoscroll>();
        let tick = || {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
            slint::platform::update_timers_and_animations();
        };
        let scrolled = first();
        autoscroll.set_origin_x(600.);
        autoscroll.set_origin_y(20.);
        autoscroll.set_active(true);
        autoscroll.set_step(-40.);
        tick();
        tick();
        assert!(
            (first() - scrolled).abs() < 1.,
            "{tab}: a press above the list leaves it ({scrolled} to {})",
            first()
        );
        autoscroll.set_origin_y(400.);
        for _ in 0..40 {
            tick();
        }
        assert!(
            (first() - top).abs() < 1.,
            "{tab}: autoscroll goes back to the top and stops there ({top} to {})",
            first()
        );
        // While autoscroll runs, a window-wide area shows the scroll cursor.
        let cursor_areas = || {
            ElementQuery::from_root(&app)
                .match_id("App::autoscroll-cursor")
                .find_all()
                .len()
        };
        assert_eq!(cursor_areas(), 1, "{tab}: the autoscroll cursor shows");
        autoscroll.set_active(false);
        autoscroll.set_step(0.);
        assert_eq!(cursor_areas(), 0, "{tab}: the normal cursor is back");
        let _ = page;
    }
}

#[test]
fn replay_play_is_disabled_while_the_launch_gate_is_closed() {
    use slint::{ModelRc, VecModel};
    let app = home();
    let library = app.global::<Library>();
    library.set_replays(ModelRc::new(VecModel::from(vec![LibraryRow {
        title: "Last Replay".into(),
        is_replay: true,
        can_play: true,
        needs_download: false,
        ..Default::default()
    }])));
    library.set_replays_state(2);
    let played = Rc::new(Cell::new(-1));
    let seen = played.clone();
    library.on_play(move |index| seen.set(index));
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Replays"));
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    library.set_play_enabled(false);
    slint::platform::update_timers_and_animations();
    let play = element(&app, AccessibleRole::Button, "Play");
    assert_eq!(play.accessible_enabled(), Some(false));
    let (x, y) = centre(&play);
    click(&app, x, y);
    assert_eq!(played.get(), -1, "a closed gate ignores Play");
    library.set_play_enabled(true);
    slint::platform::update_timers_and_animations();
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Play"));
    click(&app, x, y);
    assert_eq!(played.get(), 0);
}

/// The duplicate question docks at the bottom of the page with Skip, Keep both and Replace, and "apply to all" shows only while more than one question is left.
#[test]
fn the_duplicate_question_offers_replace_keep_both_and_skip() {
    let app = home();
    let library = app.global::<Library>();
    let answers = Rc::new(Cell::new(-1));
    let seen = answers.clone();
    library.on_answer(move |choice| seen.set(choice));
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Maps"));
    click(&app, x, y);
    library.set_question("A map named “Arabia” is already there, with other content.".into());
    library.set_questions_left(2);
    slint::platform::update_timers_and_animations();
    for label in ["Skip", "Keep both", "Replace"] {
        element(&app, AccessibleRole::Button, label);
    }
    assert_eq!(
        elements(&app, AccessibleRole::Checkbox, "Apply to all 2").len(),
        1
    );
    assert!(elements(&app, AccessibleRole::Button, "Delete").is_empty());
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Keep both"));
    click(&app, x, y);
    assert_eq!(answers.get(), 1);
    library.set_questions_left(1);
    slint::platform::update_timers_and_animations();
    assert!(elements(&app, AccessibleRole::Checkbox, "Apply to all 1").is_empty());
    library.set_question("".into());
    slint::platform::update_timers_and_animations();
    assert!(elements(&app, AccessibleRole::Button, "Replace").is_empty());
}

/// With `app_state::GENERALS_ENABLED` off, the rail has only the Zero Hour tile and Options.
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
    for name in ["Zero Hour", "Generals", "Options"] {
        assert!(
            texts_labelled(&app, name).is_empty(),
            "{name} is not written in the rail"
        );
    }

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

    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(500., 300.),
    });
    slint::platform::update_timers_and_animations();
    assert!(texts_labelled(&app, "Generals").is_empty());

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
        at.x + size.width < 1024. - RAIL,
        "left of the rail: {at:?} {size:?}"
    );
}

/// The Replays page asks for its rows when it opens, and each row shows its thumbnail or the map glyph without a preview.
#[test]
fn the_replays_page_lists_its_rows_with_the_map_thumbnail() {
    use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
    let app = home();
    let library = app.global::<Library>();
    let opened = Rc::new(Cell::new(-1));
    let folder = Rc::new(Cell::new(-1));
    let seen = opened.clone();
    library.on_opened(move |page| seen.set(page));
    let asked = folder.clone();
    library.on_open_folder(move |page| asked.set(page));
    let thumbnail = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(72, 72));
    let row = |title: &str, preview: Option<Image>| LibraryRow {
        title: title.into(),
        detail: "Alice, Bob · Tansooo".into(),
        facts: "2026-11-23 18:57 · 14 min".into(),
        note: "Legacy build 062026".into(),
        tone: "tan".into(),
        has_preview: preview.is_some(),
        // The first row has a client, the second has none.
        can_play: preview.is_some(),
        needs_download: false,
        preview: preview.unwrap_or_default(),
        is_replay: true,
        can_delete: true,
    };
    library.set_replays(ModelRc::new(VecModel::from(vec![
        row("Last Replay", Some(thumbnail)),
        row("No preview", None),
    ])));
    library.set_replays_state(2);
    library.set_replays_folder(r"C:\Replays".into());
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Replays"));
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    assert_eq!(opened.get(), 0, "the page asked for its rows");
    let items = ElementQuery::from_root(&app)
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all();
    assert_eq!(items.len(), 2);
    let first = element(&app, AccessibleRole::ListItem, "Last Replay");
    assert!(
        first.absolute_position().x >= RAIL && first.absolute_position().y > BAR,
        "beside the rail, under the bar"
    );
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Open folder"));
    click(&app, x, y);
    assert_eq!(folder.get(), 0);
    // Play only where a client plays the replay, and Delete on every replay asks first.
    let played = Rc::new(Cell::new(-1));
    let deleted = Rc::new(Cell::new(-1));
    let seen = played.clone();
    library.on_play(move |index| seen.set(index));
    let seen = deleted.clone();
    library.on_delete(move |index| seen.set(index));
    assert_eq!(elements(&app, AccessibleRole::Button, "Play").len(), 1);
    let deletes = elements(&app, AccessibleRole::Button, "Delete");
    assert_eq!(deletes.len(), 2);
    let (x, y) = centre(&elements(&app, AccessibleRole::Button, "Play")[0]);
    click(&app, x, y);
    assert_eq!(played.get(), 0);
    let (x, y) = centre(&deletes[1]);
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    assert_eq!(deleted.get(), -1, "Delete asks first");
    assert!(!elements(&app, AccessibleRole::Button, "Cancel").is_empty());
    let (x, y) = centre(&element(&app, AccessibleRole::Button, "Cancel"));
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    assert_eq!(deleted.get(), -1, "Cancel keeps the replay");
    assert!(elements(&app, AccessibleRole::Button, "Cancel").is_empty());
    let (x, y) = centre(&elements(&app, AccessibleRole::Button, "Delete")[1]);
    click(&app, x, y);
    slint::platform::update_timers_and_animations();
    // The question's Delete is the last Delete button.
    let confirm = elements(&app, AccessibleRole::Button, "Delete")
        .into_iter()
        .last()
        .unwrap();
    let (x, y) = centre(&confirm);
    click(&app, x, y);
    assert_eq!(deleted.get(), 1, "the second replay goes");
    let (x, y) = centre(&element(&app, AccessibleRole::Tab, "Maps"));
    click(&app, x, y);
    assert_eq!(opened.get(), 1);
}

/// Renders the Replays and Maps pages with the real folders of this machine into PNG files in `GENONLINE_CAPTURE_DIR`.
#[test]
#[ignore = "reads the real user data and game folders and writes two PNG files"]
fn capture_the_replays_and_maps_pages_with_real_data() {
    use genonline_launcher::{
        content::library::{self, Sources},
        game::detect::Game,
        text::i18n::Language,
    };
    use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
    let var = |name: &str| std::path::PathBuf::from(std::env::var_os(name).expect(name));
    let sources = Sources {
        language: Language::English,
        game: Game::ZeroHour,
        user_data: var("GENONLINE_USER_DATA"),
        retail: var("GENONLINE_ZH_DIR"),
        game_folder: None,
        map_cache: std::path::PathBuf::new(),
        map_records: std::path::PathBuf::new(),
        replay_index: None,
    };
    let to_ui = |rows: Vec<library::Row>| -> ModelRc<LibraryRow> {
        ModelRc::new(VecModel::from(
            rows.into_iter()
                .map(|row| {
                    let preview = row.thumbnail.as_ref().map(|small| {
                        Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                            &small.rgba,
                            small.width,
                            small.height,
                        ))
                    });
                    LibraryRow {
                        title: row.title.into(),
                        detail: row.detail.into(),
                        facts: row.facts.into(),
                        note: row.note.into(),
                        tone: row.tone.into(),
                        has_preview: preview.is_some(),
                        preview: preview.unwrap_or_default(),
                        is_replay: row.replay.is_some(),
                        can_play: row.replay.as_ref().is_some_and(|r| r.client.is_some()),
                        needs_download: false,
                        can_delete: row.deletable.is_some(),
                    }
                })
                .collect::<Vec<_>>(),
        ))
    };
    let app = home();
    let library = app.global::<Library>();
    library.set_replays(to_ui(library::replay_rows(&sources)));
    library.set_maps(to_ui(library::map_rows(&sources)));
    library.set_replays_state(2);
    library.set_maps_state(2);
    library.set_replays_folder("Replays".into());
    library.set_maps_folder("Maps".into());
    let out = var("GENONLINE_CAPTURE_DIR");
    for (view, name) in [(2, "replays"), (3, "maps")] {
        app.set_launcher_view(view);
        // The page fades in: move the mock clock past it.
        for _ in 0..40 {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
            slint::platform::update_timers_and_animations();
        }
        let pixels = app.window().take_snapshot().unwrap();
        image::save_buffer(
            out.join(format!("{name}.png")),
            pixels.as_bytes(),
            pixels.width(),
            pixels.height(),
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
}

/// The window resizes, and the home reflows: the start column grows with the window up to a
/// readable width, and the game version and Play stay centred in the rest, inside the window.
#[test]
fn the_home_reflows_with_the_window_size() {
    let app = home();
    app.set_has_test_client(true);
    for (width, height, column) in [
        (1024., 576., 412.),
        (1280., 720., (1280. - RAIL) * 0.42),
        (1920., 1080., 680.),
    ] {
        app.window()
            .set_size(slint::LogicalSize::new(width, height));
        slint::platform::update_timers_and_animations();
        let version = element(&app, AccessibleRole::Button, "Game version");
        let (at, size) = (version.absolute_position(), version.size());
        let area = (RAIL + column, width);
        let centre = at.x + size.width / 2.;
        assert!(
            (centre - (area.0 + area.1) / 2.).abs() < 1.,
            "{width} x {height}: the dropdown is centred in the hero ({centre})"
        );
        assert!(
            at.y + size.height < height - 60.,
            "{width} x {height}: Play fits under it"
        );
    }
}

/// The Maps page is a grid: more columns as the window grows, every card the same width.
#[test]
fn the_maps_grid_adds_columns_as_the_window_grows() {
    use slint::{ModelRc, VecModel};
    let app = home();
    let library = app.global::<Library>();
    let rows: Vec<LibraryRow> = (0..12)
        .map(|n| LibraryRow {
            title: format!("Map {n}").into(),
            ..Default::default()
        })
        .collect();
    library.set_maps(ModelRc::new(VecModel::from(rows)));
    library.set_maps_state(2);
    app.set_launcher_view(3);
    // Past 1280 px of content the column stops growing and centres, so 1920 px shows 6.
    for (width, columns) in [(1024., 4), (1920., 6)] {
        app.window().set_size(slint::LogicalSize::new(width, 1080.));
        slint::platform::update_timers_and_animations();
        let cards = ElementQuery::from_root(&app)
            .match_inherits("MapCard")
            .find_all();
        let top = cards[0].absolute_position().y;
        let in_first_row = cards
            .iter()
            .filter(|card| card.absolute_position().y == top)
            .count();
        assert_eq!(in_first_row, columns, "{width} px wide");
        assert!(
            cards
                .iter()
                .all(|card| (card.size().width - cards[0].size().width).abs() <= 1.),
            "{width} px wide: every card has one width, to the pixel"
        );
    }
}

#[test]
fn a_new_filter_starts_a_list_scrolled_far_down_at_the_top() {
    let app = home();
    app.set_launcher_view(3);
    let library = app.global::<Library>();
    let rows = |n: usize| -> slint::ModelRc<LibraryRow> {
        let rows: Vec<LibraryRow> = (0..n)
            .map(|i| LibraryRow {
                title: format!("Map {i}").into(),
                ..LibraryRow::default()
            })
            .collect();
        slint::ModelRc::new(slint::VecModel::from(rows))
    };
    library.set_maps(rows(60));
    library.set_maps_total(60);
    library.set_maps_state(2);
    // As Rust does: the filter shows the few rows that pass.
    let filtered = app.as_weak();
    library.on_filter(move |_| {
        let app = filtered.unwrap();
        app.global::<Library>().set_maps(rows(3));
    });
    slint::platform::update_timers_and_animations();
    let first_row = || {
        ElementQuery::from_root(&app)
            .match_accessible_role(AccessibleRole::ListItem)
            .match_predicate(|e| e.accessible_label().is_some_and(|l| l.starts_with("Map ")))
            .find_all()
            .into_iter()
            .map(|e| (e.accessible_label().unwrap(), e.absolute_position().y))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
    };
    let top = first_row();
    assert_eq!(top.0, "Map 0");

    // Scrolled to the end of the long list.
    let position = LogicalPosition::new(500., 400.);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    app.window().dispatch_event(WindowEvent::PointerScrolled {
        position,
        delta_x: 0.,
        delta_y: -100000.,
    });
    slint::platform::update_timers_and_animations();
    assert_ne!(first_row(), top, "the list scrolled");

    // A search shows three rows, from the top of the list.
    library.set_maps_search("Map".into());
    slint::platform::update_timers_and_animations();
    assert_eq!(first_row(), top);
}
