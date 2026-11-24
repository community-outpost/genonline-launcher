//! Drives the Options controls of the compiled UI with synthetic pointer and keyboard events
//! (headless software renderer, mock time). The view-model rules are tested in
//! `settings::options`; this checks the Slint side: the slider drags and steps, the number box
//! reports typing and gets the owner's text back, check boxes and selects report instead of
//! flipping themselves.

use generals_online_prototype::{
    pref_values,
    settings::options::{Id, OptionsModel},
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{
    ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::{cell::RefCell, rc::Rc};

use generals_online_prototype::ui::*;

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
    app.window().set_size(slint::LogicalSize::new(1280., 800.));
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
    use generals_online_prototype::settings::{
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
            supported: vec![(1920, 1080), (1280, 720)],
        },
    )
}

/// Records every edit the controls report.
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

    // Audio: the Music slider track spans x 988..1152 at y 133 (1280 x 800 layout).
    open(&app, 2, &model());
    click(&app, 1070., 133.);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("text MusicVolume=50"),
        "a press jumps to the position and snaps to the step of 5: {:?}",
        log.borrow()
    );

    // The value is owned by the model, which has not changed: a drag reports positions.
    log.borrow_mut().clear();
    let window = app.window();
    let start = LogicalPosition::new(1000., 133.);
    window.dispatch_event(WindowEvent::PointerMoved { position: start });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    for x in [1040., 1090., 1300., 100.] {
        window.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, 133.),
        });
    }
    window.dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(100., 133.),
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

    // Keyboard: the press focused the slider; arrows step by 5, End jumps to the maximum.
    log.borrow_mut().clear();
    click(&app, 1070., 133.);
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
    // "In game" column of "Friend comes online" (checked by default).
    click(&app, 1130., 249.);
    assert_eq!(
        *log.borrow(),
        ["check FriendOnlineInGame=false"],
        "{:?}",
        log.borrow()
    );
    click(&app, 1130., 249.);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("check FriendOnlineInGame=false"),
        "the box still shows the model value, so a second click reports the same toggle"
    );

    // The number box: typing is reported with the full text; the owner's text comes back.
    log.borrow_mut().clear();
    click(&app, 1190., 133.);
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

    // Esc: the first press leaves the focused text box and
    // stays in Options, the second behaves like Back.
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

    // The window-close question: "Discard and close" discards, then asks the window to close
    // again (by then nothing is unapplied, so the Rust handler lets it through); "Stay" only
    // dismisses the question.
    let closes = Rc::new(std::cell::Cell::new(0));
    let discards = Rc::new(std::cell::Cell::new(0));
    let counter = closes.clone();
    app.global::<Chrome>()
        .on_close(move || counter.set(counter.get() + 1));
    let counter = discards.clone();
    app.global::<Prefs>()
        .on_discard(move || counter.set(counter.get() + 1));
    app.window().set_size(slint::LogicalSize::new(1120., 700.));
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

    // The same controls in Arabic: the layout is mirrored, so the track, the check box columns
    // and the Back row sit on the other side of the window and the slider's minimum is at its
    // start edge (the right).
    app.global::<Locale>().set_rtl(true);
    app.window().set_size(slint::LogicalSize::new(1280., 800.));
    app.set_options_prompt(0);
    app.global::<Prefs>().set_has_changes(false);

    // Audio: the Music slider track spans x 128..292 at y 133 (the controls are at the left).
    log.borrow_mut().clear();
    open(&app, 2, &model());
    click(&app, 173., 133.);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("text MusicVolume=75"),
        "a quarter of the way from the left is three quarters of the range: {:?}",
        log.borrow()
    );
    log.borrow_mut().clear();
    click(&app, 173., 133.);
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

    // Social: the "In game" column is the right one of the pair (x 158), "In menus" the left one.
    log.borrow_mut().clear();
    open(&app, 3, &model());
    click(&app, 158., 249.);
    click(&app, 74., 249.);
    assert_eq!(
        *log.borrow(),
        [
            "check FriendOnlineInGame=false",
            "check FriendOnlineInMenus=false"
        ],
        "{:?}",
        log.borrow()
    );

    // No Back: the rail at the right edge (the start side) leads home through a game tile.
    app.set_launcher_view(1);
    slint::platform::update_timers_and_animations();
    let tile = i_slint_backend_testing::ElementQuery::from_root(&app)
        .match_accessible_role(i_slint_backend_testing::AccessibleRole::Tab)
        .match_predicate(|e| e.accessible_label().is_some_and(|l| l == "Zero Hour"))
        .find_first()
        .expect("the Zero Hour tile");
    let (at, size) = (tile.absolute_position(), tile.size());
    assert!(at.x >= 1280. - 72., "the rail is on the right: {at:?}");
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

/// Clicks the centre of a control and returns what it reported.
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

/// Clicks a check box and returns the toggles it reported (a click can also blur a text box,
/// which commits it).
fn click_label(app: &App, log: &Log, label: &str, nth: usize) -> Vec<String> {
    click_control(app, log, AccessibleRole::Checkbox, label, nth)
        .into_iter()
        .filter(|entry| entry.starts_with("check "))
        .collect()
}

/// Clicks a text box.
fn click_input(app: &App, log: &Log, label: &str) {
    click_control(app, log, AccessibleRole::TextInput, label, 0);
}

/// Presses Tab and Space `stops` times: every check box the keyboard can reach reports itself.
fn tab_through(app: &App, log: &Log, stops: usize) -> Vec<String> {
    log.borrow_mut().clear();
    for _ in 0..stops {
        press(app, Key::Tab);
        press(app, Key::Space);
    }
    log.borrow().clone()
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

    // Gameplay: "Right-button scrolling" needs "Alternate mouse setup"; the observer settings
    // need "Enable player observer overlay". Both parents start off here.
    model.set_check(Id::AlternateMouse, false);
    model.set_check(Id::PlayerObserver, false);
    open(&app, 0, &model);
    app.window().set_size(slint::LogicalSize::new(1280., 2400.));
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

    // Turn the parents on (the live, unapplied value): the rows react.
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

    // The Pointer matrix: only the column of the window mode in use is live, and edge scrolling
    // also needs the cursor lock of its column.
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

    // Display: "Maximum frame rate" needs "Limit frame rate"; the individual graphics options need
    // the Custom profile (index 4).
    model.set_check(Id::LimitFramerate, false);
    model.set_choice(Id::DetailProfile, 2);
    open(&app, 1, &model);
    app.window().set_size(slint::LogicalSize::new(1280., 2400.));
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

/// The texts of every settings row at `width`, per language: the row, its height, its texts.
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
    // At 1120 px every description is one line in every language: rows are 40 px (no description)
    // or about 48 px, and nothing is elided or cut.
    for (name, height, clipped) in setting_rows(&app, 1120., &LANGUAGES) {
        assert!(
            (39.5..=49.5).contains(&height) && !clipped,
            "{name}: {height} px, clipped: {clipped}"
        );
    }
}

/// The scroll bars of the open page (there is at most one).
fn scroll_bars(app: &App) -> Vec<ElementHandle> {
    ElementQuery::from_root(app)
        .match_id("ScrollColumn::bar")
        .find_all()
}

#[test]
fn the_scroll_bar_hugs_the_window_edge_and_only_shows_on_overflow() {
    platform();
    let app = App::new().unwrap();
    app.show().unwrap();
    let model = model();

    // Audio has four rows: nothing to scroll, no bar.
    open(&app, 2, &model);
    app.window().set_size(slint::LogicalSize::new(1120., 700.));
    slint::platform::update_timers_and_animations();
    assert!(
        scroll_bars(&app).is_empty(),
        "a short page has no scroll bar"
    );

    // Gameplay overflows 1120 x 700: the bar is 4 px from the window edge, in the margin of the
    // content pane, and spans the scrolling column only (below the title, above the window end).
    open(&app, 0, &model);
    app.window().set_size(slint::LogicalSize::new(1120., 700.));
    slint::platform::update_timers_and_animations();
    let bars = scroll_bars(&app);
    assert_eq!(bars.len(), 1);
    let (at, size) = (bars[0].absolute_position(), bars[0].size());
    assert_eq!(at.x + size.width, 1120. - 4., "4 px from the right edge");
    assert!(size.width <= 6. && at.y >= 76. && at.y + size.height <= 700.);

    // Mirrored: the bar is at the left edge in Arabic.
    app.global::<Locale>().set_rtl(true);
    slint::platform::update_timers_and_animations();
    let bars = scroll_bars(&app);
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].absolute_position().x, 4., "4 px from the left edge");
    app.global::<Locale>().set_rtl(false);
}
