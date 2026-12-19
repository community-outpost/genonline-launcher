//! A mouse click leaves no focus ring behind, because a leftover ring reads as a glow around the
//! button on the next screen. Switches and side navigation items take Tab focus and act on Space and Enter.

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{
    ComponentHandle, LogicalPosition,
    platform::{Key, PointerEventButton, WindowEvent},
};

use genonline_launcher::ui::*;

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

/// Shows Setup's Welcome step at the design size, which stays in place because the click handler is not wired.
fn welcome() -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(0);
    slint::platform::update_timers_and_animations();
    app
}

fn button(app: &App, label: &str) -> ElementHandle {
    let found: Vec<_> = ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .collect();
    assert_eq!(found.len(), 1, "one {label:?} button");
    found.into_iter().next().unwrap()
}

/// Reports whether the 2 px sand ring is drawn 3 px outside the button, by sampling the pixel 2 px left of its middle.
fn ring_drawn(app: &App, button: &ElementHandle) -> bool {
    ring_at(app, button, -2.)
}

/// Samples the pixel `dx` px right of the element's start edge, halfway down.
fn ring_at(app: &App, button: &ElementHandle, dx: f32) -> bool {
    slint::platform::update_timers_and_animations();
    let shot = app.window().take_snapshot().unwrap();
    let (position, size) = (button.absolute_position(), button.size());
    let x = (position.x + dx).round() as usize;
    let y = (position.y + size.height / 2.).round() as usize;
    let pixel = shot.as_slice()[y * shot.width() as usize + x];
    pixel.r > 150 && pixel.g > 130
}

fn click(app: &App, element: &ElementHandle) {
    let (position, size) = (element.absolute_position(), element.size());
    let position =
        LogicalPosition::new(position.x + size.width / 2., position.y + size.height / 2.);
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
    // The pointer moves away so that no hover state is left behind.
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(5., 5.),
    });
}

fn tab(app: &App) {
    let window = app.window();
    window.dispatch_event(WindowEvent::KeyPressed {
        text: Key::Tab.into(),
    });
    window.dispatch_event(WindowEvent::KeyReleased {
        text: Key::Tab.into(),
    });
}

#[test]
fn a_clicked_button_shows_no_ring_but_tab_does() {
    let app = welcome();
    let start = button(&app, "Get started");
    assert!(
        !ring_drawn(&app, &start),
        "no ring before anything happened"
    );

    click(&app, &start);
    assert!(!ring_drawn(&app, &start), "a click leaves no ring");

    let mut shown = false;
    for _ in 0..30 {
        tab(&app);
        if ring_drawn(&app, &start) {
            shown = true;
            break;
        }
    }
    assert!(shown, "Tab focus shows the ring");
}

/// Opens Options on the Launcher page, which has the auto-update switch.
fn launcher_options() -> App {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(4);
    app.set_launcher_view(1);
    app.set_options_tab(7);
    // Options fades in, so the mock clock runs past it before anything is sampled.
    for _ in 0..40 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
        slint::platform::update_timers_and_animations();
    }
    app
}

fn press(app: &App, text: impl Into<slint::SharedString>) {
    let text = text.into();
    let window = app.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

/// Tabs until the ring shows on the element, which `ring` measures.
fn tab_to(app: &App, ring: impl Fn() -> bool) {
    for _ in 0..60 {
        tab(app);
        if ring() {
            return;
        }
    }
    panic!("Tab never reached the element");
}

#[test]
fn tab_reaches_a_switch_and_space_toggles_it() {
    let app = launcher_options();
    let toggled = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = toggled.clone();
    app.global::<ContentInfo>()
        .on_auto_update_toggled(move |on| sink.borrow_mut().push(on));
    let found: Vec<_> =
        ElementHandle::find_by_accessible_label(&app, "Automatically update the game")
            .filter(|e| e.accessible_role() == Some(AccessibleRole::Switch))
            .collect();
    assert_eq!(found.len(), 1, "one auto-update switch");
    let switch = &found[0];
    assert!(!ring_drawn(&app, switch), "no ring before Tab");

    click(&app, switch);
    assert_eq!(toggled.borrow().len(), 1, "a click toggles");
    assert!(!ring_drawn(&app, switch), "a click leaves no ring");

    tab_to(&app, || ring_drawn(&app, switch));
    press(&app, " ");
    assert_eq!(toggled.borrow().len(), 2, "Space toggles");
}

#[test]
fn tab_reaches_a_nav_item_and_enter_and_space_select_it() {
    let app = launcher_options();
    let item = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .find(|e| e.accessible_role() == Some(AccessibleRole::Tab))
            .unwrap_or_else(|| panic!("no nav item {label:?}"))
    };
    let (storage, gameplay) = (item("Storage"), item("Gameplay"));
    assert!(!ring_at(&app, &storage, 1.), "no ring before Tab");

    tab_to(&app, || ring_at(&app, &storage, 1.));
    press(&app, "\n");
    assert_eq!(app.get_options_tab(), 8, "Enter selects the focused item");

    tab_to(&app, || ring_at(&app, &gameplay, 1.));
    press(&app, " ");
    assert_eq!(app.get_options_tab(), 0, "Space selects the focused item");
}

/// The home's game version dropdown and the Add-ons tab take Tab focus: Space opens the client
/// menu and Enter opens the Add-ons page.
#[test]
fn tab_reaches_the_game_version_and_the_add_ons_tab() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(4);
    app.set_launcher_view(0);
    app.set_has_test_client(true);
    app.set_patch_notes_enabled(true);
    app.set_patch_notes_available(true);
    for _ in 0..40 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
        slint::platform::update_timers_and_animations();
    }
    let version = button(&app, "Game version");
    tab_to(&app, || ring_drawn(&app, &version));
    press(&app, " ");
    assert_eq!(
        version.accessible_expanded(),
        Some(true),
        "Space opens the menu"
    );
    press(&app, " ");
    assert_eq!(version.accessible_expanded(), Some(false), "and closes it");

    let addons = ElementHandle::find_by_accessible_label(&app, "Add-ons")
        .find(|e| e.accessible_role() == Some(AccessibleRole::Tab))
        .expect("the Add-ons tab");
    tab_to(&app, || ring_at(&app, &addons, 1.));
    press(&app, "\n");
    assert_eq!(app.get_launcher_view(), 6, "Enter opens the add-ons");
}

/// Your mods on the Add-ons page: Tab reaches Add your own, a mod's switch and its order buttons,
/// and Space acts on each.
#[test]
fn tab_reaches_your_mods_controls_and_space_acts() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(4);
    app.set_launcher_view(6);
    let page = app.global::<Workbench>();
    let row = |name: &str, earlier: bool, later: bool| WorkbenchRow {
        name: name.into(),
        kind: "custom".into(),
        title: name.into(),
        summary: "Not checked by Generals Online".into(),
        installed: true,
        earlier,
        later,
        ..Default::default()
    };
    page.set_mods(slint::ModelRc::new(slint::VecModel::from(vec![
        row("first.big", false, true),
        row("second.big", true, false),
    ])));
    page.set_mods_folder(true);
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sink = calls.clone();
    page.on_toggle_mod(move |name| sink.borrow_mut().push(format!("toggle {name}")));
    let sink = calls.clone();
    page.on_move_mod(move |name, steps| sink.borrow_mut().push(format!("move {name} {steps}")));
    let sink = calls.clone();
    page.on_add_mod(move |folder| sink.borrow_mut().push(format!("add {folder}")));
    for _ in 0..40 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
        slint::platform::update_timers_and_animations();
    }
    let add = button(&app, "Import");
    tab_to(&app, || ring_drawn(&app, &add));
    press(&app, " ");
    let switch = ElementHandle::find_by_accessible_label(&app, "second.big")
        .find(|e| e.accessible_role() == Some(AccessibleRole::Switch))
        .expect("the mod's switch");
    tab_to(&app, || ring_drawn(&app, &switch));
    press(&app, " ");
    let earlier: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Load earlier")
        .filter(|e| e.accessible_enabled() == Some(true))
        .collect();
    assert_eq!(earlier.len(), 1, "only the second mod can load earlier");
    tab_to(&app, || ring_drawn(&app, &earlier[0]));
    press(
        &app, "
",
    );
    assert_eq!(
        *calls.borrow(),
        ["add false", "toggle second.big", "move second.big -1"]
    );
}

/// Each page keeps its own list or thumbnail choice: the toggle on Maps changes only Maps.
#[test]
fn the_view_toggle_switches_one_page_between_list_and_thumbnails() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(4);
    app.set_launcher_view(3);
    slint::platform::update_timers_and_animations();
    let views = app.global::<Views>();
    assert!(views.get_maps_grid() && !views.get_replays_grid());
    let list = ElementHandle::find_by_accessible_label(&app, "List")
        .next()
        .expect("the List view button");
    click(&app, &list);
    assert!(!views.get_maps_grid(), "Maps shows a list");
    assert!(
        !views.get_replays_grid() && views.get_catalog_grid(),
        "other pages keep theirs"
    );
    let thumbnails = ElementHandle::find_by_accessible_label(&app, "Thumbnails")
        .next()
        .expect("the Thumbnails view button");
    click(&app, &thumbnails);
    assert!(views.get_maps_grid());
}

/// The Excluded files section removes the pattern its button names, and Enter in the field adds
/// the typed pattern; a refused one stays in the field with the reason under it.
#[test]
fn excluded_files_add_and_remove_patterns() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 1080.));
    app.set_stage(4);
    app.set_launcher_view(6);
    let page = app.global::<Workbench>();
    page.set_excludes(slint::ModelRc::new(slint::VecModel::from(vec![
        slint::SharedString::from("Data/INI/a.ini"),
        "user:Maps/Old/".into(),
    ])));
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sink = calls.clone();
    page.on_remove_exclude(move |index| sink.borrow_mut().push(format!("remove {index}")));
    let (sink, weak) = (calls.clone(), app.as_weak());
    page.on_add_exclude(move |text| {
        sink.borrow_mut().push(format!("add {text}"));
        let refused = text.contains('|');
        weak.unwrap().global::<Workbench>().set_exclude_error(
            if refused {
                "A path cannot hold < > \" or |."
            } else {
                ""
            }
            .into(),
        );
    });
    slint::platform::update_timers_and_animations();
    click(&app, &button(&app, "Remove user:Maps/Old/"));
    click(
        &app,
        &ElementHandle::find_by_accessible_label(&app, "Data/INI/Object/*.ini")
            .next()
            .expect("the pattern field's placeholder"),
    );
    // The placeholder shows exactly while the field is empty.
    let empty = || {
        ElementHandle::find_by_accessible_label(&app, "Data/INI/Object/*.ini")
            .next()
            .is_some()
    };
    press(&app, "a|b");
    press(&app, "\n");
    slint::platform::update_timers_and_animations();
    assert!(!empty(), "a refused pattern stays");
    // The field still holds "a|b": take it out and type another.
    for _ in 0..3 {
        press(&app, "\u{8}");
    }
    press(&app, "Window/");
    press(&app, "\n");
    slint::platform::update_timers_and_animations();
    assert!(empty(), "an added pattern clears");
    assert_eq!(*calls.borrow(), ["remove 1", "add a|b", "add Window/"]);
}

/// A row of the load order follows a drag and moves as many places as rows it crossed; a wiggle
/// smaller than the drag threshold moves nothing.
#[test]
fn dragging_a_row_moves_it_in_the_load_order() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(4);
    app.set_launcher_view(6);
    let page = app.global::<Workbench>();
    let row = |name: &str, earlier: bool, later: bool| WorkbenchRow {
        name: name.into(),
        kind: "custom".into(),
        title: name.into(),
        summary: "Not checked by Generals Online".into(),
        installed: true,
        earlier,
        later,
        ..Default::default()
    };
    page.set_mods(slint::ModelRc::new(slint::VecModel::from(vec![
        row("first.big", false, true),
        row("second.big", true, true),
        row("third.big", true, false),
    ])));
    page.set_mods_folder(true);
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sink = calls.clone();
    page.on_move_mod(move |name, steps| sink.borrow_mut().push(format!("move {name} {steps}")));
    slint::platform::update_timers_and_animations();
    let third = ElementHandle::find_by_accessible_label(&app, "third.big")
        .find(|e| e.accessible_role() == Some(AccessibleRole::ListItem))
        .expect("the third row");
    let (at, size) = (third.absolute_position(), third.size());
    let window = app.window();
    let drag = |dy: f32| {
        let start = LogicalPosition::new(at.x + 80., at.y + size.height / 2.);
        let end = LogicalPosition::new(start.x, start.y + dy);
        window.dispatch_event(WindowEvent::PointerMoved { position: start });
        window.dispatch_event(WindowEvent::PointerPressed {
            position: start,
            button: PointerEventButton::Left,
        });
        window.dispatch_event(WindowEvent::PointerMoved { position: end });
        window.dispatch_event(WindowEvent::PointerReleased {
            position: end,
            button: PointerEventButton::Left,
        });
        slint::platform::update_timers_and_animations();
    };
    drag(-2.);
    assert!(calls.borrow().is_empty(), "a wiggle is not a drag");

    // While the third row is held over the first, the first and second move down into its place.
    let title_y = |name: &str| {
        ElementHandle::find_by_accessible_label(&app, name)
            .find(|e| e.accessible_role() == Some(AccessibleRole::Text))
            .expect("the row's title")
            .absolute_position()
            .y
    };
    let first_before = title_y("first.big");
    let start = LogicalPosition::new(at.x + 80., at.y + size.height / 2.);
    let held = LogicalPosition::new(start.x, start.y - 2. * size.height);
    window.dispatch_event(WindowEvent::PointerMoved { position: start });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    window.dispatch_event(WindowEvent::PointerMoved { position: held });
    for _ in 0..20 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
        slint::platform::update_timers_and_animations();
    }
    assert_eq!(
        title_y("first.big"),
        first_before + size.height,
        "the first row made room"
    );
    window.dispatch_event(WindowEvent::PointerReleased {
        position: held,
        button: PointerEventButton::Left,
    });
    slint::platform::update_timers_and_animations();
    assert_eq!(*calls.borrow(), ["move third.big -2"]);
    assert_eq!(page.get_drag_group(), "", "the drag ended");
}

/// Community add-ons and Browse: Tab reaches a community item's switch and Delete, and a catalog
/// card's Subscribe, and Space or Enter acts on each.
#[test]
fn tab_reaches_community_mod_controls_and_the_store() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(4);
    app.set_launcher_view(6);
    let page = app.global::<Workbench>();
    page.set_community(slint::ModelRc::new(slint::VecModel::from(vec![
        WorkbenchRow {
            name: "rise-of-the-reds@1.87".into(),
            kind: "catalog".into(),
            title: "Rise of the Reds".into(),
            summary: "Not checked by Generals Online".into(),
            installed: true,
            ..Default::default()
        },
    ])));
    page.set_mods_folder(true);
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let sink = calls.clone();
    page.on_toggle_catalog(move |id| sink.borrow_mut().push(format!("toggle {id}")));
    let sink = calls.clone();
    page.on_delete_catalog(move |id| sink.borrow_mut().push(format!("delete {id}")));
    let sink = calls.clone();
    page.on_browse(move || sink.borrow_mut().push("browse".into()));
    let sink = calls.clone();
    page.on_install_catalog(move |index| sink.borrow_mut().push(format!("install {index}")));
    for _ in 0..40 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(16));
        slint::platform::update_timers_and_animations();
    }
    let switch = ElementHandle::find_by_accessible_label(&app, "Rise of the Reds")
        .find(|e| e.accessible_role() == Some(AccessibleRole::Switch))
        .expect("the community mod's switch");
    tab_to(&app, || ring_drawn(&app, &switch));
    press(&app, " ");
    // The row's Delete is the small square one; it asks first, in the window's dialog.
    let delete = ElementHandle::find_by_accessible_label(&app, "Delete")
        .find(|e| e.accessible_role() == Some(AccessibleRole::Button) && e.size().width < 40.)
        .expect("the community mod's Delete");
    tab_to(&app, || ring_drawn(&app, &delete));
    press(&app, "\n");
    let ask = app.global::<DeleteAsk>();
    assert_eq!(ask.get_kind(), "catalog");
    assert_eq!(ask.get_name(), "rise-of-the-reds@1.87");
    assert_eq!(ask.get_title(), "Rise of the Reds");
    slint::platform::update_timers_and_animations();
    let confirm = ElementHandle::find_by_accessible_label(&app, "Delete")
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button) && e.size().width >= 40.)
        .max_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y))
        .expect("the dialog's Delete");
    tab_to(&app, || ring_drawn(&app, &confirm));
    press(&app, " ");
    assert_eq!(ask.get_kind(), "", "the dialog closed");
    page.set_addons_browse(true);
    slint::platform::update_timers_and_animations();
    assert_eq!(
        app.get_launcher_view(),
        6,
        "Browse is part of the Add-ons tab"
    );
    page.set_catalog(slint::ModelRc::new(slint::VecModel::from(vec![
        CatalogRow {
            index: 3,
            title: "Contra HUD".into(),
            detail: "Add-on · 2".into(),
            action: "install".into(),
            ..Default::default()
        },
    ])));
    slint::platform::update_timers_and_animations();
    let install = button(&app, "Subscribe");
    tab_to(&app, || ring_drawn(&app, &install));
    press(&app, " ");
    assert_eq!(
        *calls.borrow(),
        [
            "toggle rise-of-the-reds@1.87",
            "delete rise-of-the-reds@1.87",
            "browse",
            "install 3"
        ]
    );
}

/// An installed mod has its own rail tile under its game: picking it plays the mod, and picking
/// the game again leaves the mod.
#[test]
fn a_mod_tile_plays_the_mod_and_the_game_tile_leaves_it() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_stage(4);
    app.set_launcher_view(5);
    let page = app.global::<Workbench>();
    page.set_zero_hour_mods(slint::ModelRc::new(slint::VecModel::from(vec![RailMod {
        id: "rise-of-the-reds@1-87".into(),
        title: "Rise of the Reds".into(),
        badge: "RR".into(),
        game: 0,
    }])));
    let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let (sink, weak) = (calls.clone(), app.as_weak());
    page.on_play_mod(move |game, id| {
        sink.borrow_mut().push(format!("play {game} {id}"));
        weak.unwrap()
            .global::<Workbench>()
            .set_active_mod(ActiveMod {
                id: id.clone(),
                title: "Rise of the Reds".into(),
                ..Default::default()
            });
    });
    let (sink, weak) = (calls.clone(), app.as_weak());
    page.on_leave_mod(move || {
        sink.borrow_mut().push("leave".into());
        weak.unwrap()
            .global::<Workbench>()
            .set_active_mod(ActiveMod::default());
    });
    slint::platform::update_timers_and_animations();
    let tile = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .find(|e| e.accessible_role() == Some(AccessibleRole::Tab))
            .unwrap_or_else(|| panic!("the {label} tile"))
    };
    click(&app, &tile("Rise of the Reds"));
    slint::platform::update_timers_and_animations();
    assert_eq!(app.get_launcher_view(), 0, "the mod's home");
    assert!(tile("Rise of the Reds").accessible_item_selected() == Some(true));
    assert!(tile("Zero Hour").accessible_item_selected() == Some(false));
    click(&app, &tile("Zero Hour"));
    slint::platform::update_timers_and_animations();
    assert_eq!(*calls.borrow(), ["play 0 rise-of-the-reds@1-87", "leave"]);
    assert!(tile("Zero Hour").accessible_item_selected() == Some(true));
}
