//! Drives the Options controls of the compiled UI with synthetic pointer and keyboard events
//! (headless software renderer, mock time). The view-model rules are tested in
//! `settings::options`; this checks the Slint side: the slider drags and steps, the number box
//! reports typing and gets the owner's text back, check boxes and selects report instead of
//! flipping themselves.

use generals_online_prototype::{pref_values, settings::options::OptionsModel};
use slint::{
    ComponentHandle, LogicalPosition, ModelRc, SharedString, VecModel,
    platform::{Key, PointerEventButton, WindowEvent},
};
use std::{cell::RefCell, rc::Rc};

slint::include_modules!();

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
    app.set_stage(3);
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

    // Audio: the Music slider track spans x 988..1152 at y 174 (1280 x 800 layout).
    open(&app, 2, &model());
    click(&app, 1070., 174.);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("text MusicVolume=50"),
        "a press jumps to the position and snaps to the step of 5: {:?}",
        log.borrow()
    );

    // The value is owned by the model, which has not changed: a drag reports positions.
    log.borrow_mut().clear();
    let window = app.window();
    let start = LogicalPosition::new(1000., 174.);
    window.dispatch_event(WindowEvent::PointerMoved { position: start });
    window.dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: PointerEventButton::Left,
    });
    for x in [1040., 1090., 1300., 100.] {
        window.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, 174.),
        });
    }
    window.dispatch_event(WindowEvent::PointerReleased {
        position: LogicalPosition::new(100., 174.),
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
    click(&app, 1070., 174.);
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
    click(&app, 1122., 308.);
    assert_eq!(
        *log.borrow(),
        ["check FriendOnlineInGame=false"],
        "{:?}",
        log.borrow()
    );
    click(&app, 1122., 308.);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("check FriendOnlineInGame=false"),
        "the box still shows the model value, so a second click reports the same toggle"
    );

    // The number box: typing is reported with the full text; the owner's text comes back.
    log.borrow_mut().clear();
    click(&app, 1190., 178.);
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

    // Esc (WPF `MainWindow_PreviewKeyDown`): the first press leaves the focused text box and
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
    app.window().set_size(slint::LogicalSize::new(960., 600.));
    app.set_launcher_view(1);
    app.set_options_tab(1);
    slint::platform::update_timers_and_animations();
    app.global::<Prefs>().set_has_changes(true);
    app.set_options_prompt(5);
    slint::platform::update_timers_and_animations();
    click(&app, 893., 551.);
    assert_eq!(
        (app.get_options_prompt(), closes.get(), discards.get()),
        (0, 0, 0)
    );
    app.set_options_prompt(5);
    slint::platform::update_timers_and_animations();
    click(&app, 763., 551.);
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

    // Audio: the Music slider track spans x 128..292 at y 174 (the controls are at the left).
    log.borrow_mut().clear();
    open(&app, 2, &model());
    click(&app, 173., 174.);
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("text MusicVolume=75"),
        "a quarter of the way from the left is three quarters of the range: {:?}",
        log.borrow()
    );
    log.borrow_mut().clear();
    click(&app, 173., 174.);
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
    click(&app, 158., 308.);
    click(&app, 74., 308.);
    assert_eq!(
        *log.borrow(),
        [
            "check FriendOnlineInGame=false",
            "check FriendOnlineInMenus=false"
        ],
        "{:?}",
        log.borrow()
    );

    // Back sits at the right end of the sidebar: the left end is the page now.
    app.set_launcher_view(1);
    slint::platform::update_timers_and_animations();
    click(&app, 1180., 76.);
    assert_eq!(app.get_launcher_view(), 0, "Back is at the right now");
    app.global::<Locale>().set_rtl(false);
}
