use generals_online_prototype::{
    Language,
    api::BasicStats,
    eac::EacStatus,
    main_page::{Event, MainPage},
    text,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{path::PathBuf, time::Duration};
slint::include_modules!();

/// The launcher home network state of a fixture.
#[derive(Clone, Copy, PartialEq)]
enum Net {
    Online,
    Checking,
    Unavailable,
    Running,
}

/// The anti-cheat row of the Troubleshooting tab.
#[derive(Clone, Copy)]
enum Eac {
    Installed,
    NotInstalled,
    Restart,
    Busy,
    Failed,
}

impl Net {
    /// Drives the real state machine to the state, so fixtures show what the app shows.
    fn page(self) -> MainPage {
        let mut page = MainPage::default();
        page.reduce(Event::Entered {
            game_running: self == Self::Running,
        });
        match self {
            Self::Online => {
                page.reduce(Event::StatsSucceeded {
                    stats: BasicStats {
                        players: 1_412,
                        lobbies: 34,
                    },
                    protocol_label: "HTTP/2.0 · primary".into(),
                    latency_ms: 83,
                });
            }
            Self::Unavailable => {
                page.reduce(Event::StatsFailed);
            }
            Self::Checking | Self::Running => {}
        }
        page
    }
}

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
    /// Detected folders offered on the game-location page.
    candidates: bool,
    /// The placeholder update download on the launcher home (no update flow exists yet).
    preview_update: bool,
    /// Network and game state of the launcher home.
    net: Net,
    /// Anti-cheat row of Troubleshooting.
    eac: Eac,
    /// An install-or-repair failure line under the button.
    eac_error: bool,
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
    candidates: true,
    preview_update: false,
    net: Net::Online,
    eac: Eac::Installed,
    eac_error: false,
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
            name: "game-location-none-found",
            stage: 1,
            candidates: false,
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
            error: "Confirm your game folder before continuing.",
            ..BASE
        },
        Shot {
            name: "launcher-home",
            stage: 3,
            preview_update: true,
            ..BASE
        },
        Shot {
            name: "launcher-home-de",
            stage: 3,
            language: 1,
            preview_update: true,
            ..BASE
        },
        Shot {
            name: "launcher-home-test",
            stage: 3,
            channel: 1,
            preview_update: true,
            ..BASE
        },
        Shot {
            name: "launcher-home-min",
            stage: 3,
            preview_update: true,
            size: (1120., 700.),
            ..BASE
        },
        Shot {
            name: "launcher-home-ready",
            stage: 3,
            ..BASE
        },
        Shot {
            name: "launcher-home-running",
            stage: 3,
            net: Net::Running,
            ..BASE
        },
        Shot {
            name: "launcher-home-checking",
            stage: 3,
            net: Net::Checking,
            ..BASE
        },
        Shot {
            name: "launcher-home-offline",
            stage: 3,
            net: Net::Unavailable,
            ..BASE
        },
        Shot {
            name: "launcher-home-offline-de",
            stage: 3,
            language: 1,
            net: Net::Unavailable,
            ..BASE
        },
        Shot {
            name: "launcher-home-running-de",
            stage: 3,
            language: 1,
            net: Net::Running,
            ..BASE
        },
        Shot {
            name: "launcher-home-ready-de",
            stage: 3,
            language: 1,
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
        Shot {
            name: "launcher-options-troubleshooting-eac-missing",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            net: Net::Unavailable,
            eac: Eac::NotInstalled,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-eac-busy",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            eac: Eac::Busy,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-eac-restart",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            eac: Eac::Restart,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-eac-error-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            eac: Eac::Failed,
            eac_error: true,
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
        let de = shot.language == 1;
        let cards = if shot.candidates {
            vec![
                Candidate {
                    title: "Zero Hour (Steam)".into(),
                    path: r"C:\Demo\Steam\steamapps\common\Zero Hour (screenshot fixture)".into(),
                    tag: "Steam".into(),
                },
                Candidate {
                    title: "Zero Hour (EA)".into(),
                    path: r"C:\Demo\EA Games\Zero Hour (screenshot fixture)".into(),
                    tag: "EA".into(),
                },
            ]
        } else {
            Vec::new()
        };
        app.set_candidates(ModelRc::new(VecModel::from(cards)));
        app.set_exe_text("240117".into());
        app.set_exe_tone("green".into());
        app.set_patch_text("1.0.1".into());
        app.set_patch_tone("green".into());
        app.set_version_text("Version 240117".into());
        app.set_patch_fact(
            if de {
                "Community-Patch 1.0.1"
            } else {
                "Community patch 1.0.1"
            }
            .into(),
        );
        app.set_anticheat_text(
            if de {
                "Easy Anti-Cheat bereit"
            } else {
                "Easy Anti-Cheat ready"
            }
            .into(),
        );
        app.set_anticheat_ready(true);
        app.set_has_test_client(true);
        app.set_preview_update(shot.preview_update);
        let language = if de {
            Language::German
        } else {
            Language::English
        };
        let page = shot.net.page();
        let view = page.view();
        let stats = page.stats.unwrap_or_default();
        app.set_game_running(page.game_running);
        app.set_can_play(page.can_play());
        app.set_status_title(
            if page.game_running {
                text::running_title(language)
            } else {
                ""
            }
            .into(),
        );
        app.set_play_text(text::play_button_label(&page, language).into());
        app.set_home_state(match shot.net {
            Net::Online => 0,
            Net::Checking => 1,
            Net::Unavailable => 2,
            Net::Running => 3,
        });
        app.set_home_note(text::home_note(view, language).into());
        app.set_status_detail(
            if shot.net == Net::Unavailable {
                text::offline_detail(language)
            } else {
                ""
            }
            .into(),
        );
        app.set_chip_text(
            if page.stats.is_some() {
                text::players_online(stats.players, language)
            } else {
                String::new()
            }
            .into(),
        );
        app.set_lobbies(stats.lobbies);
        app.set_lobbies_text(text::format_count(stats.lobbies, language).into());
        app.set_players_text(text::format_count(stats.players, language).into());
        let (detail, status, tone) = text::network_row(&page, language);
        app.set_net_detail(detail.into());
        app.set_net_status(status.into());
        app.set_net_tone(tone.into());
        let eac_status = match shot.eac {
            Eac::Installed | Eac::Busy => EacStatus::Installed,
            Eac::NotInstalled => EacStatus::NotInstalled,
            Eac::Restart => EacStatus::RestartRequired {
                component: "Easy Anti-Cheat".into(),
            },
            Eac::Failed => EacStatus::NotInstalled,
        };
        let (detail, status, tone) = text::eac_row(Some(&eac_status), language);
        app.set_eac_detail(detail.into());
        app.set_eac_status(status.into());
        app.set_eac_tone(tone.into());
        let (action, enabled) =
            text::eac_action(Some(&eac_status), matches!(shot.eac, Eac::Busy), language);
        app.set_eac_action_text(action.into());
        app.set_eac_action_enabled(enabled);
        let message = match shot.eac {
            Eac::Restart => text::eac_done_text(&eac_status, language).to_owned(),
            Eac::Failed => text::eac_error_text(
                &generals_online_prototype::eac::EacError::UacCancelled,
                language,
            ),
            _ => String::new(),
        };
        app.set_eac_message(message.into());
        app.set_eac_message_error(shot.eac_error);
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
