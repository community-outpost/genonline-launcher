use slint::ComponentHandle;
use std::{path::PathBuf, time::Duration};
slint::include_modules!();

/// One screenshot fixture: page properties set directly on the compiled `App`.
struct Shot {
    name: &'static str,
    stage: i32,
    language: i32,
    acknowledged: bool,
    error: &'static str,
    launcher_view: i32,
    options_tab: i32,
    channel: i32,
    size: (f32, f32),
}

const BASE: Shot = Shot {
    name: "",
    stage: 0,
    language: 0,
    acknowledged: false,
    error: "",
    launcher_view: 0,
    options_tab: 1,
    channel: 0,
    size: (1280., 800.),
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("Supply an explicit screenshot output directory")?;
    slint::platform::set_platform(Box::new(i_slint_backend_testing::TestingBackend::new(
        i_slint_backend_testing::TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
            ..Default::default()
        },
    )))?;
    std::fs::create_dir_all(&output)?;
    let app = App::new()?;
    app.set_storage_note(
        "Screenshot fixture — no installation, profile or game files created.".into(),
    );
    app.show()?;
    let shots = [
        Shot {
            name: "welcome",
            ..BASE
        },
        Shot {
            name: "welcome-de",
            language: 1,
            ..BASE
        },
        Shot {
            name: "game-location",
            stage: 1,
            ..BASE
        },
        Shot {
            name: "game-location-error",
            stage: 1,
            error: "The folder must contain Generals.exe and W3DZH.big.",
            ..BASE
        },
        Shot {
            name: "review",
            stage: 2,
            ..BASE
        },
        Shot {
            name: "review-acknowledged",
            stage: 2,
            acknowledged: true,
            ..BASE
        },
        Shot {
            name: "review-error",
            stage: 2,
            error: "Acknowledge the prototype limitation before continuing.",
            ..BASE
        },
        Shot {
            name: "launcher-home",
            stage: 3,
            ..BASE
        },
        Shot {
            name: "launcher-home-de",
            stage: 3,
            language: 1,
            ..BASE
        },
        Shot {
            name: "launcher-home-test",
            stage: 3,
            channel: 1,
            ..BASE
        },
        Shot {
            name: "launcher-home-min",
            stage: 3,
            size: (1120., 700.),
            ..BASE
        },
        Shot {
            name: "launcher-options-display",
            stage: 3,
            launcher_view: 1,
            ..BASE
        },
        Shot {
            name: "launcher-options-content",
            stage: 3,
            launcher_view: 1,
            options_tab: 4,
            ..BASE
        },
        Shot {
            name: "launcher-options-min",
            stage: 3,
            launcher_view: 1,
            size: (1120., 700.),
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            ..BASE
        },
    ];
    for shot in shots {
        app.window()
            .set_size(slint::LogicalSize::new(shot.size.0, shot.size.1));
        app.set_stage(shot.stage);
        app.set_language(shot.language);
        app.set_game_path(if shot.stage > 0 {
            r"C:\Demo\Zero Hour (screenshot fixture)".into()
        } else {
            "".into()
        });
        app.set_acknowledged(shot.acknowledged);
        app.set_error_message(shot.error.into());
        app.set_launcher_view(shot.launcher_view);
        app.set_options_tab(shot.options_tab);
        app.set_channel(shot.channel);
        // Mock time also drives the radar sweep and pings; 1.13s steps keep the sweep off its start angle.
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1130));
        slint::platform::update_timers_and_animations();
        let pixels = app.window().take_snapshot()?;
        let path = output.join(format!("{}.png", shot.name));
        image::save_buffer(
            &path,
            pixels.as_bytes(),
            pixels.width(),
            pixels.height(),
            image::ColorType::Rgba8,
        )?;
        println!(
            "{} ({} x {})",
            path.display(),
            pixels.width(),
            pixels.height()
        );
    }
    app.hide()?;
    Ok(())
}
