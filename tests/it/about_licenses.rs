//! Options › About › Licenses on the compiled UI (headless software renderer): every entry opens
//! its text through `About.view`, the viewer shows the lines it is given, "Back to About" and a
//! page change return to the list.

use generals_online_prototype::licenses::{self, Notice};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, rc::Rc};

use generals_online_prototype::ui::*;

fn start() -> App {
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        },
    )))
    .unwrap();
    let app = App::new().unwrap();
    app.window().set_size(slint::LogicalSize::new(1280., 800.));
    app.show().unwrap();
    app.set_stage(4);
    app.set_launcher_view(1);
    app.set_options_tab(6);
    slint::platform::update_timers_and_animations();
    app
}

fn button(app: &App, label: &str) -> ElementHandle {
    let found: Vec<ElementHandle> = ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .collect();
    assert_eq!(found.len(), 1, "exactly one button labelled {label:?}");
    found.into_iter().next().unwrap()
}

fn shows_text(app: &App, text: &str) -> bool {
    ElementHandle::find_by_accessible_label(app, text)
        .any(|e| e.accessible_role() == Some(AccessibleRole::Text))
}

#[test]
fn every_license_opens_in_the_viewer_and_back_returns_to_the_list() {
    let app = start();
    let about = app.global::<About>();
    about.set_version("1.0.13".into());
    about.set_packages(312);

    // The owner (options_ui::wire_about) fills the lines and opens the viewer.
    let requested = Rc::new(RefCell::new(Vec::new()));
    let (sink, weak) = (requested.clone(), app.as_weak());
    about.on_view(move |index| {
        sink.borrow_mut().push(index);
        let app = weak.upgrade().unwrap();
        let notice = Notice::from_index(index).unwrap();
        let lines: Vec<SharedString> = notice.lines().into_iter().map(Into::into).collect();
        app.global::<About>()
            .set_lines(ModelRc::new(VecModel::from(lines)));
        app.global::<About>().set_viewing(index);
    });

    assert!(shows_text(&app, "1.0.13"), "the version is shown");
    assert!(shows_text(
        &app,
        "312 open-source packages built into the launcher"
    ));

    let entries = [
        "License",
        "Epic Online Services SDK",
        "GameNetworkingSockets",
        "Microsoft Detours",
        "IBM Plex Sans",
        "Noto Sans Arabic",
        "Lucide",
        "Rust packages",
    ];
    for (index, name) in entries.iter().enumerate() {
        button(&app, &format!("View the license of {name}")).invoke_accessible_default_action();
        slint::platform::update_timers_and_animations();
        assert_eq!(requested.borrow().last(), Some(&(index as i32)), "{name}");
        assert_eq!(about.get_viewing(), index as i32);
        let first = Notice::ALL[index]
            .lines()
            .into_iter()
            .find(|line| !line.trim().is_empty())
            .unwrap();
        assert!(
            shows_text(&app, &first),
            "{name}: the viewer shows {first:?}"
        );

        button(&app, "Back to About").invoke_accessible_default_action();
        slint::platform::update_timers_and_animations();
        assert_eq!(about.get_viewing(), -1, "{name}: back to the list");
    }

    // Leaving the page closes an open text.
    button(&app, "View the license of Lucide").invoke_accessible_default_action();
    slint::platform::update_timers_and_animations();
    assert_eq!(about.get_viewing(), 6);
    app.set_options_tab(5);
    slint::platform::update_timers_and_animations();
    assert_eq!(about.get_viewing(), -1);
    assert!(licenses::rust_package_count() > 0);
}
