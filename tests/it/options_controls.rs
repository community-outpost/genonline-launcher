//! The view-model rules are tested in `settings::options`. These tests check the Slint side of the
//! Options controls with synthetic pointer and keyboard events on the headless software renderer.

use genonline_launcher::{
    pref_values,
    settings::options::{Id, OptionsModel},
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{
    ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::{cell::RefCell, rc::Rc};

use genonline_launcher::ui::*;

type Log = Rc<RefCell<Vec<String>>>;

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

fn type_text(app: &App, text: &str) {
    for c in text.chars() {
        let text = SharedString::from(c.to_string());
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn press(app: &App, key: Key) {
    let text: SharedString = key.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

/// Sets the globals the way the app does and opens Options on `tab`.
fn open(app: &App, tab: i32, model: &OptionsModel) {
    app.window().set_size(slint::LogicalSize::new(1152., 720.));
    app.set_stage(4);
    app.set_launcher_view(1);
    app.set_options_tab(tab);
    app.set_game_path(r"C:\Demo\Zero Hour (test)".into());
    let prefs = app.global::<Prefs>();
    prefs.set_v(pref_values!(PrefValues, model));
    prefs.set_resolutions(ModelRc::new(VecModel::from(vec![
        SharedString::from("1920 × 1080"),
        SharedString::from("1280 × 720"),
    ])));
    prefs.set_page_dirty(ModelRc::new(VecModel::from(vec![false; 4])));
    slint::platform::update_timers_and_animations();
}

fn model() -> OptionsModel {
    use genonline_launcher::settings::{
        ini::IniValues,
        json::GameSettingsFile,
        options::{DisplayFacts, Launch},
    };
    OptionsModel::load(
        Some(&GameSettingsFile::default()),
        &IniValues::default(),
        Launch {
            windowed: false,
            width: 1920,
            height: 1080,
        },
        &DisplayFacts {
            native: (1920, 1080),
            refresh_rate: 60,
            supported: vec![(1920, 1080), (1280, 720)],
        },
    )
}

fn record(app: &App) -> Log {
    let log: Log = Rc::default();
    let prefs = app.global::<Prefs>();
    let sink = log.clone();
    prefs.on_set_text(move |id, text| sink.borrow_mut().push(format!("text {id}={text}")));
    let sink = log.clone();
    prefs.on_set_check(move |id, value| sink.borrow_mut().push(format!("check {id}={value}")));
    let sink = log.clone();
    prefs.on_set_choice(move |id, item| sink.borrow_mut().push(format!("choice {id}={item}")));
    let sink = log.clone();
    prefs.on_commit_text(move |id| sink.borrow_mut().push(format!("commit {id}")));
    log
}

#[test]
fn options_controls_report_edits() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    let app = App::new().unwrap();
    app.show().unwrap();
    let log = record(&app);

    // Audio: the Music slider track spans x 850..1014 at y 150 to 178, clicked at its middle row 164 (1152 x 720 layout).
    open(&app, 2, &model());
    click(&app, 932., 164.);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("text MusicVolume=50"),
        "a press jumps to the position and snaps to the step of 5: {:?}",
        log.borrow()
    );

    // The value is owned by the model, which has not changed: a drag reports positions.
    log.borrow_mut().clear();
    let window = app.window();
    let start = LogicalPosition::new(866., 164.);
    window.dispatch_event(WindowEvent::PointerMoved { position: start });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    for x in [906., 956., 1100., 100.] {
        window.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, 164.),
        });
    }
    window.dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(100., 164.),
        button: PointerEventButton::Left,
    });
    let drag = log.borrow().clone();
    assert!(drag.len() >= 4, "{drag:?}");
    assert_eq!(
        drag.last().unwrap(),
        "text MusicVolume=0",
        "left of the track clamps"
    );
    assert!(
        drag.contains(&"text MusicVolume=100".to_owned()),
        "right of it clamps: {drag:?}"
    );

    // Keyboard: the press focused the slider, arrows step by 5, and End jumps to the maximum.
    log.borrow_mut().clear();
    click(&app, 932., 164.);
    log.borrow_mut().clear();
    press(&app, Key::RightArrow);
    press(&app, Key::PageUp);
    press(&app, Key::End);
    press(&app, Key::Home);
    // The model still says 55 (the default), so steps are relative to it.
    assert_eq!(
        *log.borrow(),
        [
            "text MusicVolume=60",
            "text MusicVolume=100",
            "text MusicVolume=100",
            "text MusicVolume=0"
        ],
        "arrow +5, page +50 (clamped), End, Home"
    );

    // Social: a check box reports the new value and does not flip itself.
    log.borrow_mut().clear();
    open(&app, 3, &model());
    // "In game" column of "Friend comes online" (checked by default), clicked at its centre.
    click(&app, 982., 327.);
    assert_eq!(
        *log.borrow(),
        ["check FriendOnlineInGame=false"],
        "{:?}",
        log.borrow()
    );
    click(&app, 982., 327.);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("check FriendOnlineInGame=false"),
        "the box still shows the model value, so a second click reports the same toggle"
    );

    // The number box reports typing with the full text, and the owner's text comes back.
    log.borrow_mut().clear();
    click(&app, 1052., 151.);
    type_text(&app, "7");
    let typed = log.borrow().clone();
    assert!(
        typed
            .iter()
            .any(|entry| entry.starts_with("text ChatDuration=")),
        "{typed:?}"
    );
    assert!(
        typed.iter().any(|entry| entry == "text ChatDuration=307"),
        "{typed:?}"
    );
    let shown = app.global::<Prefs>().get_v().chat_duration;
    assert_eq!(
        shown, "30",
        "the model did not take the edit, the box shows the model again"
    );

    // The first Esc leaves the focused text box, and the second behaves like Back.
    assert_eq!(app.get_launcher_view(), 1);
    press(&app, Key::Escape);
    assert_eq!(
        app.get_launcher_view(),
        1,
        "the first Esc only blurs the text box"
    );
    press(&app, Key::Escape);
    assert_eq!(
        app.get_launcher_view(),
        0,
        "no unapplied changes: back to the home"
    );

    // With unapplied changes Esc asks the Back question instead of leaving.
    app.set_launcher_view(1);
    slint::platform::update_timers_and_animations();
    app.global::<Prefs>().set_has_changes(true);
    press(&app, Key::Escape);
    assert_eq!(app.get_launcher_view(), 1);
    assert_eq!(app.get_options_prompt(), 1, "the leave question is open");
    // Esc answers an open question with "stay".
    press(&app, Key::Escape);
    assert_eq!(app.get_options_prompt(), 0);
    assert_eq!(app.get_launcher_view(), 1);
    app.set_options_prompt(5);
    press(&app, Key::Escape);
    assert_eq!(
        app.get_options_prompt(),
        0,
        "the close question is cancelled too"
    );
    assert_eq!(app.get_launcher_view(), 1);

    // On the home Esc does nothing.
    app.global::<Prefs>().set_has_changes(false);
    app.set_launcher_view(0);
    slint::platform::update_timers_and_animations();
    press(&app, Key::Escape);
    assert_eq!(app.get_launcher_view(), 0);
    assert_eq!(app.get_options_prompt(), 0);

    // "Discard and close" discards, then asks the window to close again, which passes because nothing is unapplied.
    // "Stay" only dismisses the question.
    let closes = Rc::new(std::cell::Cell::new(0));
    let discards = Rc::new(std::cell::Cell::new(0));
    let counter = closes.clone();
    app.global::<Chrome>()
        .on_close(move || counter.set(counter.get() + 1));
    let counter = discards.clone();
    app.global::<Prefs>()
        .on_discard(move || counter.set(counter.get() + 1));
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    app.set_launcher_view(1);
    app.set_options_tab(1);
    slint::platform::update_timers_and_animations();
    app.global::<Prefs>().set_has_changes(true);
    app.set_options_prompt(5);
    slint::platform::update_timers_and_animations();
    let at = |label: &str| {
        let button = element(&app, AccessibleRole::Button, label, 0);
        let (p, s) = (button.absolute_position(), button.size());
        (p.x + s.width / 2., p.y + s.height / 2.)
    };
    let (x, y) = at("Stay");
    click(&app, x, y);
    assert_eq!(
        (app.get_options_prompt(), closes.get(), discards.get()),
        (0, 0, 0)
    );
    app.set_options_prompt(5);
    slint::platform::update_timers_and_animations();
    let (x, y) = at("Discard and close");
    click(&app, x, y);
    assert_eq!(
        (app.get_options_prompt(), closes.get(), discards.get()),
        (0, 1, 1)
    );

    // In Arabic the layout is mirrored, so the slider's minimum is at its start edge, which is the right.
    app.global::<Locale>().set_rtl(true);
    app.window().set_size(slint::LogicalSize::new(1152., 720.));
    app.set_options_prompt(0);
    app.global::<Prefs>().set_has_changes(false);

    // The Music slider track spans x 138..302 at y 150 to 178, clicked at its middle row 164 with the controls at the left.
    log.borrow_mut().clear();
    open(&app, 2, &model());
    click(&app, 183., 164.);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("text MusicVolume=75"),
        "a quarter of the way from the left is three quarters of the range: {:?}",
        log.borrow()
    );
    log.borrow_mut().clear();
    click(&app, 183., 164.);
    log.borrow_mut().clear();
    press(&app, Key::RightArrow);
    press(&app, Key::LeftArrow);
    press(&app, Key::Home);
    assert_eq!(
        *log.borrow(),
        [
            "text MusicVolume=50",
            "text MusicVolume=60",
            "text MusicVolume=0"
        ],
        "Right is \"less\" and Left is \"more\" when the minimum is on the right"
    );

    // Social: the "In game" column is the right one of the pair (x 162), "In menus" the left one.
    log.borrow_mut().clear();
    open(&app, 3, &model());
    click(&app, 168., 327.);
    click(&app, 84., 327.);
    assert_eq!(
        *log.borrow(),
        [
            "check FriendOnlineInGame=false",
            "check FriendOnlineInMenus=false"
        ],
        "{:?}",
        log.borrow()
    );

    // In Arabic there is no Back, and the rail at the right edge leads home through a game tile.
    app.set_launcher_view(1);
    slint::platform::update_timers_and_animations();
    let tile = i_slint_backend_testing::ElementQuery::from_root(&app)
        .match_accessible_role(i_slint_backend_testing::AccessibleRole::Tab)
        .match_predicate(|e| e.accessible_label().is_some_and(|l| l == "Zero Hour"))
        .find_first()
        .expect("the Zero Hour tile");
    let (at, size) = (tile.absolute_position(), tile.size());
    assert!(at.x >= 1152. - 72., "the rail is on the right: {at:?}");
    click(&app, at.x + size.width / 2., at.y + size.height / 2.);
    assert_eq!(app.get_launcher_view(), 0);
    app.global::<Locale>().set_rtl(false);
}

/// The testing platform of this thread (every test runs on its own thread).
fn platform() {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
}

/// The `nth` control of `role` with the accessible label `label` (a row's own text has the same
/// label, so the role picks the control).
fn element(app: &App, role: AccessibleRole, label: &str, nth: usize) -> ElementHandle {
    let wanted = label.to_owned();
    ElementQuery::from_root(app)
        .match_accessible_role(role)
        .match_predicate(move |e| e.accessible_label().is_some_and(|l| l == wanted))
        .find_all()
        .into_iter()
        .nth(nth)
        .unwrap_or_else(|| panic!("no {role:?} labelled {label:?} (#{nth})"))
}

fn click_control(
    app: &App,
    log: &Log,
    role: AccessibleRole,
    label: &str,
    nth: usize,
) -> Vec<String> {
    log.borrow_mut().clear();
    let target = element(app, role, label, nth);
    let (position, size) = (target.absolute_position(), target.size());
    click(
        app,
        position.x + size.width / 2.,
        position.y + size.height / 2.,
    );
    log.borrow().clone()
}

/// Returns only the toggles that a click on a check box reports, because a click can also blur a text box and commit it.
fn click_label(app: &App, log: &Log, label: &str, nth: usize) -> Vec<String> {
    click_control(app, log, AccessibleRole::Checkbox, label, nth)
        .into_iter()
        .filter(|entry| entry.starts_with("check "))
        .collect()
}

fn click_input(app: &App, log: &Log, label: &str) {
    click_control(app, log, AccessibleRole::TextInput, label, 0);
}

/// Presses Tab and Space `stops` times: every check box the keyboard can reach reports itself.
fn tab_through(app: &App, log: &Log, stops: usize) -> Vec<String> {
    log.borrow_mut().clear();
    let page = app.get_options_tab();
    for _ in 0..stops {
        press(app, Key::Tab);
        press(app, Key::Space);
        // Space on a side navigation item selects its page, and Space on a rail tile leaves
        // Options for another view: the page under test is put back.
        if app.get_launcher_view() != 1 {
            app.set_launcher_view(1);
        }
        if app.get_options_tab() != page {
            app.set_options_tab(page);
        }
    }
    // Putting the page back also commits the text boxes, which are not check boxes.
    let log = log.borrow();
    log.iter()
        .filter(|e| e.starts_with("check "))
        .cloned()
        .collect()
}

/// Shows the model the way the app does after an edit.
fn show(app: &App, model: &OptionsModel) {
    app.global::<Prefs>().set_v(pref_values!(PrefValues, model));
    slint::platform::update_timers_and_animations();
}

#[test]
fn dependent_settings_follow_their_parent_without_losing_values() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    let log = record(&app);
    let mut model = model();

    // Right-button scrolling needs Alternate mouse setup, and the observer settings need the player observer overlay.
    model.set_check(Id::AlternateMouse, false);
    model.set_check(Id::PlayerObserver, false);
    open(&app, 0, &model);
    app.window().set_size(slint::LogicalSize::new(1152., 2400.));
    slint::platform::update_timers_and_animations();

    let right = "Right-button scrolling with alternate mouse";
    assert_eq!(click_label(&app, &log, right, 0), Vec::<String>::new());
    assert_eq!(
        click_label(&app, &log, "Show observer income rate", 0),
        Vec::<String>::new()
    );
    assert_eq!(
        click_label(&app, &log, "Notify about player milestones", 0),
        Vec::<String>::new()
    );
    // The value box of a dependent row does not take typing either.
    click_input(&app, &log, "Statistics font size");
    type_text(&app, "9");
    assert_eq!(
        *log.borrow(),
        Vec::<String>::new(),
        "typing into a dimmed box"
    );
    // The keyboard cannot reach them: Tab and Space only hit the live rows.
    let reached = tab_through(&app, &log, 40);
    assert!(!reached.is_empty(), "the live check boxes still react");
    for dependent in [
        "RightMouseScroll",
        "ShowMoneyPerMinute",
        "ObserverPowerUsage",
        "ObserverPowerPurchase",
        "ObserverMilestones",
    ] {
        assert!(
            !reached.iter().any(|entry| entry.contains(dependent)),
            "{dependent} was reached with its parent off: {reached:?}"
        );
    }
    assert!(
        reached.iter().any(|entry| entry.contains("Retaliation")),
        "{reached:?}"
    );

    // Their values are still there, not cleared.
    let shown = app.global::<Prefs>().get_v();
    assert!(shown.right_mouse_scroll && shown.observer_milestones);

    // The parents are turned on in the live, unapplied value, so the rows react.
    model.set_check(Id::AlternateMouse, true);
    model.set_check(Id::PlayerObserver, true);
    show(&app, &model);
    assert_eq!(
        click_label(&app, &log, right, 0),
        ["check RightMouseScroll=false"]
    );
    assert_eq!(
        click_label(&app, &log, "Show observer income rate", 0),
        ["check ShowMoneyPerMinute=true"]
    );
    click_input(&app, &log, "Statistics font size");
    type_text(&app, "9");
    assert!(
        log.borrow()
            .iter()
            .any(|entry| entry.starts_with("text ObserverStatsFontSize=")),
        "{:?}",
        log.borrow()
    );
    let reached = tab_through(&app, &log, 40);
    assert!(
        reached
            .iter()
            .any(|entry| entry.contains("RightMouseScroll")),
        "{reached:?}"
    );

    // Only the column of the window mode in use is live, and edge scrolling also needs the cursor lock of its column.
    model.set_check(Id::Windowed, true);
    model.set_check(Id::CursorLockWindowed, false);
    model.set_check(Id::CursorLockFullscreen, true);
    show(&app, &model);
    let cursor = "Keep cursor inside the game: ";
    let edge = "Scroll at screen edges: ";
    assert_eq!(
        click_label(&app, &log, &format!("{cursor}Fullscreen"), 0),
        Vec::<String>::new(),
        "fullscreen column while windowed"
    );
    assert_eq!(
        click_label(&app, &log, &format!("{edge}Windowed"), 0),
        Vec::<String>::new(),
        "edge scrolling without the windowed cursor lock"
    );
    assert_eq!(
        click_label(&app, &log, &format!("{cursor}Windowed"), 0),
        ["check CursorLockWindowed=true"]
    );
    model.set_check(Id::CursorLockWindowed, true);
    show(&app, &model);
    assert_eq!(
        click_label(&app, &log, &format!("{edge}Windowed"), 0),
        ["check EdgeScrollWindowed=true"]
    );
    model.set_check(Id::Windowed, false);
    show(&app, &model);
    assert_eq!(
        click_label(&app, &log, &format!("{edge}Fullscreen"), 0),
        ["check EdgeScrollFullscreen=false"]
    );

    // Maximum frame rate needs Limit frame rate, and the individual graphics options need the Custom profile (index 4).
    model.set_check(Id::LimitFramerate, false);
    model.set_choice(Id::DetailProfile, 2);
    open(&app, 1, &model);
    app.window().set_size(slint::LogicalSize::new(1152., 2400.));
    slint::platform::update_timers_and_animations();
    click_input(&app, &log, "Maximum frame rate");
    type_text(&app, "5");
    assert_eq!(
        *log.borrow(),
        Vec::<String>::new(),
        "frame rate while unlimited"
    );
    assert_eq!(
        click_label(&app, &log, "3D shadows", 0),
        Vec::<String>::new(),
        "a preset owns the effects"
    );
    assert_eq!(
        click_label(&app, &log, "Heat effects", 0),
        Vec::<String>::new()
    );
    model.set_check(Id::LimitFramerate, true);
    model.set_choice(Id::DetailProfile, 4);
    show(&app, &model);
    click_input(&app, &log, "Maximum frame rate");
    type_text(&app, "5");
    assert!(
        log.borrow()
            .iter()
            .any(|entry| entry.starts_with("text FpsLimit=")),
        "{:?}",
        log.borrow()
    );
    assert_eq!(
        click_label(&app, &log, "3D shadows", 0),
        ["check ShadowVolumes=false"]
    );
}

#[test]
fn a_locked_page_ignores_every_control() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    let log = record(&app);
    let model = model();
    open(&app, 0, &model);
    assert_eq!(
        click_label(&app, &log, "Retaliation", 0),
        ["check Retaliation=false"],
        "an unlocked page reports the click"
    );
    app.global::<Prefs>().set_read_only(true);
    slint::platform::update_timers_and_animations();
    assert_eq!(
        click_label(&app, &log, "Retaliation", 0),
        Vec::<String>::new()
    );
    click_input(&app, &log, "Maximum camera height");
    type_text(&app, "1");
    assert_eq!(*log.borrow(), Vec::<String>::new());
    app.global::<Prefs>().set_read_only(false);
    slint::platform::update_timers_and_animations();
    assert_eq!(
        click_label(&app, &log, "Retaliation", 0),
        ["check Retaliation=false"]
    );
}

/// The languages of the row checks: English, German, Russian, Arabic (mirrored).
const LANGUAGES: [(&str, bool); 4] = [("", false), ("de", false), ("ru", false), ("ar", true)];

/// Returns each settings row's label, height and whether its text is clipped, for every language and tab at `width`.
fn setting_rows(app: &App, width: f32, languages: &[(&str, bool)]) -> Vec<(String, f32, bool)> {
    let model = model();
    let mut found = Vec::new();
    for &(code, rtl) in languages {
        slint::select_bundled_translation(code).unwrap();
        app.global::<Locale>().set_rtl(rtl);
        for tab in 0..4 {
            app.window().set_size(slint::LogicalSize::new(width, 2600.));
            open(app, tab, &model);
            app.window().set_size(slint::LogicalSize::new(width, 2600.));
            slint::platform::update_timers_and_animations();
            let texts = ElementQuery::from_root(app)
                .match_accessible_role(AccessibleRole::Text)
                .find_all();
            for row in ElementQuery::from_root(app)
                .match_inherits("SettingRow")
                .find_all()
            {
                let (at, size) = (row.absolute_position(), row.size());
                let inside: Vec<_> = texts
                    .iter()
                    .filter(|t| {
                        let p = t.absolute_position();
                        p.y >= at.y
                            && p.y < at.y + size.height
                            && p.x >= at.x
                            && p.x < at.x + size.width
                    })
                    .collect();
                let name = inside
                    .first()
                    .and_then(|t| t.accessible_label())
                    .map_or_else(String::new, |l| format!("{code}/{tab}: {l}"));
                let clipped = inside
                    .iter()
                    .any(|t| t.absolute_position().y + t.size().height > at.y + size.height + 0.5);
                found.push((name, size.height, clipped));
            }
        }
    }
    slint::select_bundled_translation("").unwrap();
    app.global::<Locale>().set_rtl(false);
    found
}

#[test]
fn settings_rows_grow_with_wrapped_text() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    // In a narrow window the descriptions wrap and the rows grow with them instead of cutting
    // the second line off.
    let narrow = setting_rows(&app, 700., &LANGUAGES);
    assert!(
        narrow.iter().any(|(_, height, _)| *height > 56.),
        "a wrapped description makes its row taller"
    );
    for (name, height, clipped) in narrow {
        assert!(!clipped, "{name}: {height} px, the text is cut off");
    }
}

#[test]
fn setting_descriptions_fit_one_line_at_the_design_width() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    // At 1024 px every description is one line in every language: rows are 40 px (no description)
    // or about 48 px, and nothing is elided or cut.
    for (name, height, clipped) in setting_rows(&app, 1024., &LANGUAGES) {
        assert!(
            (39.5..=49.5).contains(&height) && !clipped,
            "{name}: {height} px, clipped: {clipped}"
        );
    }
}

/// The scroll bars of the open page (there is at most one).
fn scroll_bars(app: &App) -> Vec<ElementHandle> {
    ElementQuery::from_root(app)
        .match_id("ScrollBar::track")
        .find_all()
}

#[test]
fn the_scroll_bar_sits_at_the_window_edge_and_only_shows_on_overflow() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    let model = model();

    // Audio has four rows: nothing to scroll, no bar.
    open(&app, 2, &model);
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    slint::platform::update_timers_and_animations();
    assert!(
        scroll_bars(&app).is_empty(),
        "a short page has no scroll bar"
    );

    // Gameplay overflows 1024 x 576: the 10 px bar is 4 px inside the window edge, centred under
    // the 18 px arrows, and starts beside the rows, below the page title.
    open(&app, 0, &model);
    app.window().set_size(slint::LogicalSize::new(1024., 576.));
    slint::platform::update_timers_and_animations();
    let bars = scroll_bars(&app);
    assert_eq!(bars.len(), 1);
    let (at, size) = (bars[0].absolute_position(), bars[0].size());
    assert_eq!(at.x + size.width, 1024. - 4., "4 px inside the window edge");
    assert!(size.width == 10. && at.y >= 110. && at.y < 160. && at.y + size.height <= 576.);

    // Mirrored: the bar is at the left edge in Arabic.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let bars = scroll_bars(&app);
    assert_eq!(bars.len(), 1);
    assert_eq!(
        bars[0].absolute_position().x,
        4.,
        "4 px inside the window edge"
    );
    app.global::<Locale>().set_rtl(false);
}

#[test]
fn the_scroll_bar_drags_pages_on_its_track_and_takes_the_wheel() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    open(&app, 0, &model());
    // The row probe reads only rows on screen, so the window is shorter than the design size and
    // a page moves past the first row (a 352 px column under the 72 px title row).
    app.window().set_size(slint::LogicalSize::new(1024., 468.));
    slint::platform::update_timers_and_animations();
    let bars = scroll_bars(&app);
    assert_eq!(bars.len(), 1);
    let (at, size) = (bars[0].absolute_position(), bars[0].size());
    let x = at.x + size.width / 2.;
    let first_row = || {
        ElementQuery::from_root(&app)
            .match_inherits("SettingRow")
            .find_first()
            .unwrap()
            .absolute_position()
            .y
    };
    let top = first_row();
    let window = app.window();
    let wheel = |delta_y: f32| {
        let position = LogicalPosition::new(x, at.y + 10.);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y,
        });
        slint::platform::update_timers_and_animations();
    };
    let drag = |from: f32, to: f32| {
        let position = LogicalPosition::new(x, from);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        for step in 1..=4 {
            let y = from + (to - from) * step as f32 / 4.;
            window.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(x, y),
            });
        }
        window.dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, to),
            button: PointerEventButton::Left,
        });
        slint::platform::update_timers_and_animations();
    };

    // The wheel over the bar scrolls the column, between its top and its end.
    wheel(-10000.);
    let end = first_row();
    assert!(end < top - 20., "the column scrolls ({top} to {end})");
    wheel(10000.);
    assert_eq!(first_row(), top, "the wheel stops at the top");
    wheel(-20.);
    assert_eq!(first_row(), top - 20., "the wheel over the bar scrolls");
    wheel(20.);

    // A press on the track below the thumb pages down, one above it pages back up.
    click(&app, x, at.y + size.height - 4.);
    slint::platform::update_timers_and_animations();
    let paged = first_row();
    assert!(
        paged <= top - (top - end).min(200.) + 0.5,
        "the track pages ({top} to {paged})"
    );
    while first_row() > end {
        click(&app, x, at.y + size.height - 4.);
        slint::platform::update_timers_and_animations();
    }
    click(&app, x, at.y + 4.);
    slint::platform::update_timers_and_animations();
    assert!(first_row() > end, "the track pages back up");
    wheel(10000.);

    // The thumb follows the pointer while it is held, and stops at the end of the column.
    drag(at.y + 12., at.y + 22.);
    let dragged = first_row();
    assert!(
        dragged < top - 5.,
        "dragging the thumb scrolls ({top} to {dragged})"
    );
    drag(at.y + 22., 5000.);
    assert_eq!(first_row(), end, "the drag stops at the end");
}

#[test]
fn the_drop_down_scroll_bar_pages_and_drags_without_closing_the_list() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    open(&app, 1, &model());
    let resolutions: Vec<SharedString> = (0..20).map(|n| format!("Mode {n}").into()).collect();
    app.global::<Prefs>()
        .set_resolutions(ModelRc::new(VecModel::from(resolutions)));
    slint::platform::update_timers_and_animations();
    let select = ElementQuery::from_root(&app)
        .match_inherits("Select")
        .find_first()
        .unwrap();
    let (at, size) = (select.absolute_position(), select.size());
    click(&app, at.x + size.width / 2., at.y + size.height / 2.);
    slint::platform::update_timers_and_animations();
    // The popup items report positions in the popup, which opens 4 px below the select.
    let (left, top_edge) = (at.x, at.y + size.height + 4.);
    let list_bar = || {
        scroll_bars(&app)
            .into_iter()
            .find(|bar| bar.absolute_position().x + bar.size().width <= size.width)
    };
    let bar = list_bar().expect("the long list shows its scroll bar");
    let (bar_at, bar_size) = (bar.absolute_position(), bar.size());
    let x = left + bar_at.x + bar_size.width / 2.;
    let (bar_top, bar_bottom) = (top_edge + bar_at.y, top_edge + bar_at.y + bar_size.height);
    // The first row the list shows (the select itself shows the chosen mode 0).
    let first_mode = || {
        ElementQuery::from_root(&app)
            .match_type_name("Text")
            .find_all()
            .iter()
            .filter_map(|e| {
                e.accessible_label()?
                    .strip_prefix("Mode ")?
                    .parse::<u32>()
                    .ok()
            })
            .filter(|&n| n > 0)
            .min()
    };
    let top = first_mode().unwrap();
    assert_eq!(top, 1);

    // A press on the track below the thumb pages and leaves the list open.
    click(&app, x, bar_bottom - 4.);
    slint::platform::update_timers_and_animations();
    assert!(list_bar().is_some(), "paging keeps the list open");
    let paged = first_mode().unwrap();
    assert!(paged > top + 4, "the track pages ({top} to {paged})");

    // Dragging the thumb leaves the list open as well, and after one page of 20 rows the thumb covers the middle of the track.
    let window = app.window();
    let from = LogicalPosition::new(x, (bar_top + bar_bottom) / 2.);
    window.dispatch_event(WindowEvent::PointerMoved { position: from });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: from,
        button: PointerEventButton::Left,
    });
    let to = LogicalPosition::new(x, bar_top + 20.);
    window.dispatch_event(WindowEvent::PointerMoved { position: to });
    window.dispatch_event(WindowEvent::PointerReleased {
        position: to,
        button: PointerEventButton::Left,
    });
    slint::platform::update_timers_and_animations();
    assert!(list_bar().is_some(), "dragging keeps the list open");
    assert!(first_mode().unwrap() < paged, "the drag scrolls back up");

    // A pick still closes the list, and a press outside it closes it too.
    let log = record(&app);
    click(&app, left + 40., top_edge + 40.);
    slint::platform::update_timers_and_animations();
    assert!(list_bar().is_none(), "a pick closes the list");
    assert_eq!(log.borrow().len(), 1, "{:?}", log.borrow());
    click(&app, at.x + size.width / 2., at.y + size.height / 2.);
    slint::platform::update_timers_and_animations();
    assert!(list_bar().is_some());
    click(&app, 400., 700.);
    slint::platform::update_timers_and_animations();
    assert!(list_bar().is_none(), "a press outside closes the list");
}
