use generals_online_prototype::{
    Language,
    api::BasicStats,
    diagnostics::{CheckResult, DiagnosticsResult, GraphicsAdapter, NatType, view},
    eac::EacStatus,
    integrity::IntegrityResult,
    main_page::{Event, MainPage, Offer, PATCH_NOTES_ENABLED, PatchNotes, RecoveryCheck},
    mapcache,
    options_text::{self, Latest},
    pref_values,
    selfupdate::{Notice, Version},
    settings::{
        ini::IniDocument,
        json::GameSettingsFile,
        options::{self, DisplayFacts, Id, Launch, OptionsModel, Page, Scope},
    },
    text,
    updater::Progress,
    vcruntime::{RuntimeAction, RuntimeOutcome, RuntimeReport, RuntimeStatus, RuntimeVersion},
    version::{self, PatchStatus},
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

/// The update state of the launcher home, driven through the real reducer.
#[derive(Clone, Copy, PartialEq)]
enum Upd {
    /// The check finished: up to date (with a "What's new" link).
    UpToDate,
    Checking,
    Available,
    Downloading,
    Verifying,
    Permission,
    Applying,
    /// The helper failed and the journal restored the installation.
    RolledBack,
    /// The download failed (nothing changed).
    DownloadFailed,
    /// An interrupted update needs administrator rights to undo.
    Recovery,
    /// The manifest could not be loaded.
    ServiceDown,
}

impl Upd {
    fn apply(self, page: &mut MainPage) {
        let offer = Offer {
            version: "240214".into(),
            size: 187_904_819,
            repair: false,
        };
        if self == Self::Checking || page.game_running {
            return;
        }
        if self == Self::ServiceDown {
            page.reduce(Event::UpdateCheckFailed);
            return;
        }
        let required = !matches!(self, Self::UpToDate);
        page.reduce(Event::UpdateChecked(required.then(|| offer.clone())));
        page.reduce(Event::PatchNotes(Some(PatchNotes {
            url: "https://www.playgenerals.online/patchnotes/240214".into(),
            release: if required { "240214" } else { "240117" }.into(),
        })));
        match self {
            Self::Downloading | Self::Verifying | Self::Permission | Self::Applying => {
                page.reduce(Event::UpdateRequested);
                page.reduce(Event::UpdateProgress(Progress::Downloading {
                    received: 116_391_936,
                    total: offer.size,
                }));
                if matches!(self, Self::Verifying | Self::Permission | Self::Applying) {
                    page.reduce(Event::UpdateProgress(Progress::Verifying));
                }
                if matches!(self, Self::Permission | Self::Applying) {
                    page.reduce(Event::UpdateProgress(Progress::WaitingForPermission));
                }
                if self == Self::Applying {
                    page.reduce(Event::HelperStarted);
                }
            }
            Self::RolledBack => {
                page.reduce(Event::LastUpdateFailed {
                    message: "The update could not be installed: Access to GeneralsOnlineZH_60.exe was denied.".into(),
                    restored: true,
                });
            }
            Self::DownloadFailed => {
                page.reduce(Event::UpdateRequested);
                page.reduce(Event::UpdateFailed {
                    message:
                        "The update could not be downloaded. Check your connection and try again."
                            .into(),
                    cancelled: false,
                });
            }
            Self::Recovery => {
                page.reduce(Event::Recovery(RecoveryCheck::NeedsElevation));
            }
            _ => {}
        }
    }
}

/// The Visual C++ runtime of a fixture: the home offer and the Troubleshooting row.
#[derive(Clone, Copy, PartialEq)]
enum Rt {
    Present,
    Missing,
    Outdated,
    /// The last attempt failed with the exit code of the Microsoft installer.
    MissingFailed,
    /// Troubleshooting: the user declined the prompt (a note, no error).
    MissingCancelled,
    /// The installation is running: downloading, waiting for the prompt, applying.
    Downloading,
    Permission,
    Applying,
    /// Troubleshooting: the helper finished and Windows must restart.
    RestartNote,
}

impl Rt {
    fn status(self) -> RuntimeStatus {
        match self {
            Self::Present | Self::RestartNote => RuntimeStatus::Present {
                version: RuntimeVersion::new(14, 51, 36247),
            },
            Self::Outdated => RuntimeStatus::Outdated {
                version: RuntimeVersion::new(14, 38, 33135),
            },
            _ => RuntimeStatus::Missing,
        }
    }

    /// Drives the real reducer to the state.
    fn apply(self, page: &mut MainPage, language: Language) {
        page.reduce(Event::RuntimeChecked(self.status()));
        match self {
            Self::MissingFailed => {
                page.reduce(Event::LastRuntimeFailed {
                    message: text::runtime_failure_text(
                        &RuntimeReport::from_outcome(RuntimeOutcome::Failed(1603)),
                        language,
                    ),
                });
            }
            Self::Downloading | Self::Permission | Self::Applying => {
                page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install));
                page.reduce(Event::RuntimeProgress(Progress::Downloading {
                    received: 3_145_728,
                    total: 6_941_536,
                }));
                if matches!(self, Self::Permission | Self::Applying) {
                    page.reduce(Event::RuntimeProgress(Progress::Verifying));
                    page.reduce(Event::RuntimeProgress(Progress::WaitingForPermission));
                }
                if self == Self::Applying {
                    page.reduce(Event::RuntimeHelperStarted);
                }
            }
            _ => {}
        }
    }

    /// The result line under the Troubleshooting action: text and whether it is an error.
    fn message(self, language: Language) -> (String, bool) {
        match self {
            Self::MissingFailed => text::runtime_result_line(
                &RuntimeReport::from_outcome(RuntimeOutcome::Failed(1603)),
                language,
            ),
            Self::MissingCancelled => text::runtime_result_line(
                &RuntimeReport::from_outcome(RuntimeOutcome::Cancelled),
                language,
            ),
            Self::RestartNote => text::runtime_result_line(
                &RuntimeReport::from_outcome(RuntimeOutcome::RestartRequired),
                language,
            ),
            _ => (String::new(), false),
        }
    }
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

/// The diagnostics list of the Troubleshooting tab.
#[derive(Clone, Copy, PartialEq)]
enum Diag {
    Idle,
    Running,
    Done,
}

/// The Community Patch status of a fixture (play-bar fact and Content & plugins plate).
#[derive(Clone, Copy, PartialEq)]
enum PatchFix {
    Recognized,
    /// Missing: repair recommended.
    Missing,
    /// Present but not a published release: repair recommended.
    Unrecognized,
}

impl PatchFix {
    fn status(self) -> PatchStatus {
        match self {
            Self::Recognized => PatchStatus::Recognized("1.0.1".into()),
            Self::Missing => PatchStatus::Missing,
            Self::Unrecognized => PatchStatus::Unrecognized,
        }
    }
}

/// The state of the Gameplay, Display, Audio and Social pages in a fixture.
#[derive(Clone, Copy, PartialEq)]
enum PrefFix {
    /// Loaded, nothing edited.
    Clean,
    /// Edits on three pages (a preset flipped to Custom, a slider, two toggles).
    Dirty,
    /// "Reset Gameplay to defaults" staged, so Undo is available.
    Reset,
    /// Edits while the game runs: Apply is off and the bar says why.
    Running,
    /// The parents of the conditional settings are off (observer overlay, alternate mouse, frame
    /// rate limit), the game is windowed and a preset is chosen: their rows are dimmed.
    DependentsOff,
    /// settings.json could not be read: defaults staged.
    Unreadable,
    /// The last Apply failed.
    SaveFailed,
    /// The last Apply worked.
    Saved,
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
                        players: 1_968,
                        lobbies: 519,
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

/// Fixtures that are also captured in Russian (`-ru`) and Arabic (`-ar`); the German ones are the
/// hand-written `-de` fixtures below.
const LOCALIZED: &[&str] = &[
    "welcome",
    "game-location",
    "review",
    "launcher-home",
    "launcher-home-offline",
    "launcher-home-running",
    "update-available",
    "update-downloading",
    "update-applying",
    "update-rolled-back",
    "update-recovery",
    "update-permission",
    "update-download-failed",
    "home-launcher-update",
    "home-patch-repair",
    "home-bar-warnings",
    "home-eac-missing",
    "home-patch-notes",
    "home-patch-notes-warnings",
    "options-patch-notes",
    "caption-close-hover",
    "caption-minimize-hover",
    "caption-close-hover-wizard",
    "home-runtime-missing",
    "home-runtime-update-available",
    "home-runtime-failed",
    "launcher-options-content",
    "content-patch-repair",
    "launcher-options-troubleshooting",
    "troubleshooting-results",
    "launcher-options-troubleshooting-runtime-missing",
    "launcher-options-troubleshooting-eac-restart",
    "options-gameplay",
    "options-display",
    "options-audio",
    "options-social",
    "options-gameplay-long",
    "options-display-long",
    "options-social-long",
    "options-dirty",
    "options-prompt-leave",
    "options-prompt-reset",
    "options-game-running",
    "options-saved",
    "options-dependents-gameplay",
    "options-dependents-display",
];

/// One screenshot fixture: page properties set directly on the compiled `App`.
#[derive(Clone)]
struct Shot {
    name: &'static str,
    stage: i32,
    language: i32,
    acknowledged: bool,
    error: &'static str,
    launcher_view: i32,
    options_tab: i32,
    /// The question open in the Options action bar (0 none, 1 leave, 2 discard, 3 reset page,
    /// 4 reset all, 5 close the window).
    prompt: i32,
    channel: i32,
    /// The channel menu of the version picker is open.
    menu_open: bool,
    /// State of the Gameplay, Display, Audio and Social pages.
    prefs: PrefFix,
    /// Detected folders offered on the game-location page.
    candidates: bool,
    /// The update state of the launcher home.
    update: Upd,
    /// Network and game state of the launcher home.
    net: Net,
    /// Anti-cheat row of Troubleshooting.
    eac: Eac,
    /// Visual C++ runtime (home offer and Troubleshooting row).
    rt: Rt,
    /// An install-or-repair failure line under the button.
    eac_error: bool,
    /// The diagnostics run of Troubleshooting.
    diag: Diag,
    /// Community Patch status (home fact, Content plate).
    patch: PatchFix,
    /// The launcher self-update notice of the hero.
    launcher_update: Notice,
    /// A test client is installed (the version picker has a menu and a chevron).
    test_client: bool,
    /// The patch notes feature switch forced on (`PATCH_NOTES_ENABLED` is off today): the tab bar
    /// under the title bar shows Play and Patch notes.
    patch_notes: bool,
    /// The online client is installed (its release shows in the version picker).
    client_installed: bool,
    /// The pointer rests here (logical pixels) while the shot is taken, to show a hover state.
    pointer: Option<(f32, f32)>,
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
    prompt: 0,
    channel: 0,
    menu_open: false,
    prefs: PrefFix::Clean,
    candidates: true,
    update: Upd::UpToDate,
    net: Net::Online,
    eac: Eac::Installed,
    rt: Rt::Present,
    eac_error: false,
    diag: Diag::Idle,
    patch: PatchFix::Recognized,
    launcher_update: Notice::None,
    test_client: true,
    patch_notes: false,
    client_installed: true,
    pointer: None,
    size: (960., 600.),
};

const NEXT_LAUNCHER: Version = Version([1, 0, 14, 0]);

/// A finished run with passed, warning and failed checks (fixture data, nothing measured).
fn mixed_result() -> DiagnosticsResult {
    DiagnosticsResult {
        launcher_directory: r"C:\Demo\Launcher\".into(),
        game_install_directory: r"C:\Demo\Zero Hour (screenshot fixture)".into(),
        documents_directory_path: r"C:\Demo\Documents\Command and Conquer Generals Zero Hour Data"
            .into(),
        cpu_name: "Demo CPU 8-Core Processor".into(),
        ram_amount: "31.9 GB".into(),
        graphics_adapters: vec![GraphicsAdapter {
            name: "Demo GPU".into(),
            driver_version: "31.0.15.3623".into(),
        }],
        selected_anti_cheat: "easyanticheat".into(),
        game_installation: CheckResult::passed(r"C:\Demo\Zero Hour (screenshot fixture)"),
        online_client: CheckResult::passed("240117"),
        updater_settings: CheckResult::passed("Valid"),
        documents_directory: CheckResult::passed("Writable"),
        settings_files: CheckResult::warning("Settings have not been created yet"),
        community_patch: CheckResult::passed("Published release v1.0.1"),
        managed_maps: CheckResult::warning("2 managed map files are missing"),
        map_cache: CheckResult::warning("Zero Hour MapCache.ini has 3 incomplete map entries"),
        map_cache_path:
            r"C:\Demo\Documents\Command and Conquer Generals Zero Hour Data\Maps\MapCache.ini"
                .into(),
        operating_system: CheckResult::passed("Microsoft Windows NT 10.0.26200.0"),
        path_compatibility: CheckResult::passed("Compatible path"),
        visual_cpp_runtime: CheckResult::failed("Visual C++ 2015\u{2013}2022 x86 is missing"),
        dns_success: true,
        dns_addresses: "104.21.4.5, 172.67.1.2, 2606:4700::6815:405".into(),
        cloudflare_success: true,
        cloudflare_avg_ms: 14,
        ping_success: true,
        ping_avg_ms: 48,
        ping_min_ms: 41,
        ping_max_ms: 62,
        ping_loss_percent: 0,
        protocol: "HTTP/2.0 \u{b7} primary".into(),
        http_success: true,
        http_latency_ms: 83,
        server_online: true,
        players_online: 1412,
        lobbies: 34,
        speed_test_success: true,
        download_mbps: 94.2,
        upload_mbps: 8.4,
        geo_success: true,
        geo_ip: "203.0.113.77".into(),
        geo_city: "Austin".into(),
        geo_country_code: "US".into(),
        geo_country: "United States of America".into(),
        geo_continent: "North America".into(),
        geo_isp: "Example Internet Provider".into(),
        cdn_success: true,
        update_source: "https://cdn.example.com/".into(),
        update_source_detail: "Manifest and package available".into(),
        stun_success: true,
        stun_latency_ms: 31,
        stun_external_endpoint: "203.0.113.77:54321".into(),
        turn_success: false,
        nat_type: NatType::PortRestrictedCone,
        nat_type_detail: "P2P works with STUN hole-punching".into(),
        ..DiagnosticsResult::default()
    }
}

fn diag_items(rows: Vec<view::Row>) -> ModelRc<DiagItem> {
    ModelRc::new(VecModel::from(
        rows.into_iter()
            .map(|row| DiagItem {
                header: row.header.into(),
                title: row.title.into(),
                detail: row.detail.into(),
                status: row.status.into(),
                tone: row.tone.into(),
            })
            .collect::<Vec<_>>(),
    ))
}

/// Troubleshooting and Content & plugins fixtures, written through the same globals main.rs uses.
fn apply_options_fixtures(app: &App, shot: &Shot, language: Language) {
    let diag = app.global::<Diagnostics>();
    let (rows, state, summary, warn) = match shot.diag {
        Diag::Idle => (
            Vec::new(),
            0,
            options_text::diagnostics_ready(language).to_owned(),
            false,
        ),
        Diag::Running => (
            view::rows(None, &[], language),
            1,
            options_text::diagnostics_running(language).to_owned(),
            false,
        ),
        Diag::Done => {
            let result = mixed_result();
            (
                view::rows(Some(&result), &[], language),
                2,
                view::summary(&result, language),
                result.issue_count() > 0,
            )
        }
    };
    diag.set_items(diag_items(rows));
    diag.set_state(state);
    diag.set_summary(summary.into());
    diag.set_summary_warn(warn);
    diag.set_can_copy(shot.diag == Diag::Done);
    diag.set_repair_enabled(true);

    let content = app.global::<ContentInfo>();
    let patch = shot.patch.status();
    let (installed, installed_tone) = options_text::patch_installed(Some(&patch), language);
    content.set_patch_installed(installed.into());
    content.set_patch_installed_tone(installed_tone.into());
    content.set_patch_repair_notice(
        options_text::patch_repair_notice(
            Some(&patch),
            version::community_patch_repair_recommended(&patch, true),
            language,
        )
        .unwrap_or_default()
        .into(),
    );
    let integrity = IntegrityResult {
        missing_managed_map_files: 2,
        tracked_map_files: 14,
        zero_hour_map_cache: mapcache::MapCacheInspection {
            game_name: "Zero Hour".into(),
            path: PathBuf::from(r"C:\Demo\Documents\Maps\MapCache.ini"),
            exists: true,
            needs_repair: true,
            missing_initial_camera_positions: 3,
            is_malformed: false,
            description: String::new(),
        },
        community_patch_issue: None,
    };
    let (maps, maps_tone) = options_text::maps_pill(&integrity, language);
    content.set_maps_status(maps.into());
    content.set_maps_tone(maps_tone.into());
    let (cache, cache_tone) =
        options_text::map_cache_pill(&integrity.zero_hour_map_cache, language);
    content.set_mapcache_status(cache.into());
    content.set_mapcache_tone(cache_tone.into());
    content.set_integrity_summary(
        options_text::integrity_summary(&integrity, Some(&patch), language).into(),
    );
    content.set_patch_latest(
        options_text::latest_text(&Latest::Known("v1.0.1".into()), language).into(),
    );
    content.set_patch_link(true);
    content.set_launcher_dir(r"C:\Demo\Launcher".into());
    content
        .set_documents_dir(r"C:\Demo\Documents\Command and Conquer Generals Zero Hour Data".into());
}

/// Fixture Options.ini: custom graphics, a few non-default values (never read from disk).
const FIXTURE_INI: &str = "; screenshot fixture\r\nResolution = 1600 900\r\nStaticGameLOD = Custom\r\nMusicVolume = 40\r\nScrollFactor = 80\r\nMaxParticleCount = 2500\r\nAntiAliasing = 4\r\nUseShadowVolumes = yes\r\nTextureReduction = 1\r\n";

/// Fills the `Prefs` global from a real view-model, like src/prefs_ui.rs does.
fn apply_prefs_fixture(app: &App, shot: &Shot, language: Language) {
    let facts = DisplayFacts {
        native: (1920, 1080),
        supported: vec![
            (3840, 2160),
            (2560, 1440),
            (1920, 1200),
            (1920, 1080),
            (1680, 1050),
            (1600, 900),
            (1440, 900),
            (1366, 768),
            (1280, 1024),
            (1280, 720),
            (1024, 768),
            (800, 600),
        ],
    };
    let ini = IniDocument::parse(FIXTURE_INI).values();
    let launch = Launch {
        windowed: false,
        width: 1920,
        height: 1080,
    };
    let settings = GameSettingsFile::default();
    let mut model = if shot.prefs == PrefFix::Unreadable {
        OptionsModel::load(None, &ini, launch, &facts)
    } else {
        OptionsModel::load(Some(&settings), &ini, launch, &facts)
    };
    match shot.prefs {
        PrefFix::Dirty | PrefFix::Running | PrefFix::SaveFailed => {
            model.set_choice(Id::DetailProfile, 3);
            model.set_check(Id::ShowTrees, false);
            model.set_text(Id::MusicVolume, "70");
            model.set_text(Id::CameraMovement, "125");
            model.set_check(Id::FriendOnlineInMenus, false);
        }
        PrefFix::Reset => {
            model.stage_defaults(Scope::Page(Page::Gameplay));
            model.set_check(Id::Retaliation, false);
        }
        PrefFix::DependentsOff => {
            model.set_check(Id::PlayerObserver, false);
            model.set_check(Id::AlternateMouse, false);
            model.set_check(Id::LimitFramerate, false);
            model.set_check(Id::Windowed, true);
            model.set_choice(Id::DetailProfile, 2);
        }
        PrefFix::Clean | PrefFix::Unreadable | PrefFix::Saved => {}
    }
    let prefs = app.global::<Prefs>();
    prefs.set_v(pref_values!(PrefValues, &model));
    prefs.set_resolutions(ModelRc::new(VecModel::from(
        model
            .resolutions()
            .iter()
            .map(|&(w, h)| options::resolution_label(w, h).into())
            .collect::<Vec<slint::SharedString>>(),
    )));
    let changed = model.changed_pages();
    prefs.set_has_changes(model.has_unsaved_changes());
    prefs.set_changed_pages(options_text::changed_pages_text(&changed, language).into());
    prefs.set_page_dirty(ModelRc::new(VecModel::from(
        Page::ALL
            .iter()
            .map(|page| changed.contains(page))
            .collect::<Vec<_>>(),
    )));
    prefs.set_can_undo(model.can_undo());
    prefs.set_read_only(shot.prefs == PrefFix::Running);
    let (notice, tone) = match shot.prefs {
        PrefFix::Running => (
            options_text::settings_game_running(language).to_owned(),
            "tan",
        ),
        PrefFix::Unreadable => (
            options_text::settings_unreadable(language).to_owned(),
            "tan",
        ),
        PrefFix::Saved => (options_text::settings_saved(language).to_owned(), "green"),
        PrefFix::SaveFailed => (
            options_text::settings_save_failed(
                &options::ApplyError::Ini(std::io::Error::from(
                    std::io::ErrorKind::PermissionDenied,
                )),
                language,
            ),
            "danger",
        ),
        _ => (String::new(), "muted"),
    };
    prefs.set_notice(notice.into());
    prefs.set_notice_tone(tone.into());
    prefs.set_replay_dir(
        r"C:\Demo\Documents\Command and Conquer Generals Zero Hour Data\Replays".into(),
    );
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("Supply an explicit screenshot output directory")?;
    // Optional name filters after the directory: only fixtures whose name contains one of them.
    let filters: Vec<String> = std::env::args().skip(2).collect();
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
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "launcher-home-de",
            stage: 3,
            language: 1,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "launcher-home-test",
            stage: 3,
            channel: 1,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "launcher-home-large",
            stage: 3,
            update: Upd::Available,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "launcher-home-ready",
            stage: 3,
            ..BASE
        },
        Shot {
            name: "launcher-home-menu",
            stage: 3,
            menu_open: true,
            ..BASE
        },
        Shot {
            name: "launcher-home-menu-test",
            stage: 3,
            channel: 1,
            menu_open: true,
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
            name: "update-checking",
            stage: 3,
            update: Upd::Checking,
            ..BASE
        },
        Shot {
            name: "update-available",
            stage: 3,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "update-available-de",
            stage: 3,
            update: Upd::Available,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-downloading",
            stage: 3,
            update: Upd::Downloading,
            ..BASE
        },
        Shot {
            name: "update-downloading-de",
            stage: 3,
            update: Upd::Downloading,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-downloading-large",
            stage: 3,
            update: Upd::Downloading,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "update-verifying",
            stage: 3,
            update: Upd::Verifying,
            ..BASE
        },
        Shot {
            name: "update-permission",
            stage: 3,
            update: Upd::Permission,
            ..BASE
        },
        Shot {
            name: "update-applying",
            stage: 3,
            update: Upd::Applying,
            ..BASE
        },
        Shot {
            name: "update-applying-de",
            stage: 3,
            update: Upd::Applying,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-rolled-back",
            stage: 3,
            update: Upd::RolledBack,
            ..BASE
        },
        Shot {
            name: "update-rolled-back-de",
            stage: 3,
            update: Upd::RolledBack,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-download-failed",
            stage: 3,
            update: Upd::DownloadFailed,
            ..BASE
        },
        Shot {
            name: "update-recovery",
            stage: 3,
            update: Upd::Recovery,
            ..BASE
        },
        Shot {
            name: "update-recovery-de",
            stage: 3,
            update: Upd::Recovery,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-service-down",
            stage: 3,
            update: Upd::ServiceDown,
            ..BASE
        },
        Shot {
            name: "update-up-to-date",
            stage: 3,
            update: Upd::UpToDate,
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
            name: "content-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 4,
            ..BASE
        },
        Shot {
            name: "home-launcher-update",
            stage: 3,
            launcher_update: Notice::Available(NEXT_LAUNCHER),
            ..BASE
        },
        Shot {
            name: "home-launcher-update-de",
            stage: 3,
            language: 1,
            launcher_update: Notice::Available(NEXT_LAUNCHER),
            ..BASE
        },
        Shot {
            name: "home-launcher-update-downloading",
            stage: 3,
            launcher_update: Notice::Downloading {
                version: NEXT_LAUNCHER,
                percent: 42,
            },
            ..BASE
        },
        Shot {
            name: "home-patch-repair",
            stage: 3,
            patch: PatchFix::Missing,
            ..BASE
        },
        Shot {
            name: "home-patch-repair-de",
            stage: 3,
            language: 1,
            patch: PatchFix::Unrecognized,
            ..BASE
        },
        Shot {
            name: "home-patch-repair-update-available",
            stage: 3,
            patch: PatchFix::Missing,
            update: Upd::Available,
            ..BASE
        },
        // The sandbox state: update available, anti-cheat not installed, Community Patch missing,
        // no test client. The facts of the bar's right column used to run off the window.
        Shot {
            name: "home-bar-warnings",
            stage: 3,
            update: Upd::Available,
            patch: PatchFix::Missing,
            eac: Eac::NotInstalled,
            test_client: false,
            client_installed: false,
            ..BASE
        },
        Shot {
            name: "home-bar-warnings-de",
            stage: 3,
            language: 1,
            update: Upd::Available,
            patch: PatchFix::Unrecognized,
            eac: Eac::NotInstalled,
            test_client: false,
            client_installed: false,
            ..BASE
        },
        // Anti-cheat missing only: one amber chip in the bottom end corner of the hero.
        Shot {
            name: "home-eac-missing",
            stage: 3,
            eac: Eac::NotInstalled,
            ..BASE
        },
        // The patch notes switch forced on: the tab bar appears under the title bar.
        Shot {
            name: "home-patch-notes",
            stage: 3,
            patch_notes: true,
            ..BASE
        },
        Shot {
            name: "home-patch-notes-warnings",
            stage: 3,
            patch_notes: true,
            update: Upd::Available,
            patch: PatchFix::Missing,
            eac: Eac::NotInstalled,
            ..BASE
        },
        Shot {
            name: "options-patch-notes",
            stage: 3,
            patch_notes: true,
            launcher_view: 1,
            options_tab: 0,
            ..BASE
        },
        // The window controls with the pointer over them (top-right corner).
        Shot {
            name: "caption-close-hover",
            stage: 3,
            pointer: Some((940., 16.)),
            ..BASE
        },
        Shot {
            name: "caption-minimize-hover",
            stage: 3,
            pointer: Some((894., 16.)),
            ..BASE
        },
        Shot {
            name: "caption-close-hover-wizard",
            stage: 0,
            pointer: Some((940., 16.)),
            ..BASE
        },
        Shot {
            name: "content-patch-repair",
            stage: 3,
            launcher_view: 1,
            options_tab: 4,
            patch: PatchFix::Missing,
            ..BASE
        },
        Shot {
            name: "content-patch-repair-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 4,
            patch: PatchFix::Unrecognized,
            ..BASE
        },
        Shot {
            name: "content-large",
            stage: 3,
            launcher_view: 1,
            options_tab: 4,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "troubleshooting-running",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            diag: Diag::Running,
            ..BASE
        },
        Shot {
            name: "troubleshooting-results",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            diag: Diag::Done,
            ..BASE
        },
        Shot {
            name: "troubleshooting-results-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            diag: Diag::Done,
            ..BASE
        },
        Shot {
            name: "troubleshooting-results-large",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            diag: Diag::Done,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "launcher-options-large",
            stage: 3,
            launcher_view: 1,
            size: (1280., 800.),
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
        Shot {
            name: "home-runtime-missing",
            stage: 3,
            rt: Rt::Missing,
            ..BASE
        },
        Shot {
            name: "home-runtime-missing-de",
            stage: 3,
            language: 1,
            rt: Rt::Missing,
            ..BASE
        },
        Shot {
            name: "home-runtime-outdated",
            stage: 3,
            rt: Rt::Outdated,
            ..BASE
        },
        Shot {
            name: "home-runtime-failed",
            stage: 3,
            rt: Rt::MissingFailed,
            ..BASE
        },
        Shot {
            name: "home-runtime-failed-de",
            stage: 3,
            language: 1,
            rt: Rt::MissingFailed,
            ..BASE
        },
        Shot {
            name: "home-runtime-downloading",
            stage: 3,
            rt: Rt::Downloading,
            ..BASE
        },
        Shot {
            name: "home-runtime-permission-de",
            stage: 3,
            language: 1,
            rt: Rt::Permission,
            ..BASE
        },
        Shot {
            name: "home-runtime-applying",
            stage: 3,
            rt: Rt::Applying,
            ..BASE
        },
        Shot {
            name: "home-runtime-update-available",
            stage: 3,
            rt: Rt::Missing,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "home-runtime-update-available-de",
            stage: 3,
            language: 1,
            rt: Rt::Missing,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-missing",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::Missing,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-outdated-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::Outdated,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-failed",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::MissingFailed,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-cancelled-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::MissingCancelled,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-restart",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::RestartNote,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-present-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            ..BASE
        },
        Shot {
            name: "options-gameplay",
            stage: 3,
            launcher_view: 1,
            options_tab: 0,
            ..BASE
        },
        Shot {
            name: "options-gameplay-large",
            stage: 3,
            launcher_view: 1,
            options_tab: 0,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-gameplay-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 0,
            ..BASE
        },
        Shot {
            name: "options-gameplay-de-large",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 0,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-display",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            ..BASE
        },
        Shot {
            name: "options-display-large",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-display-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            ..BASE
        },
        Shot {
            name: "options-display-de-large",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-audio",
            stage: 3,
            launcher_view: 1,
            options_tab: 2,
            ..BASE
        },
        Shot {
            name: "options-audio-large",
            stage: 3,
            launcher_view: 1,
            options_tab: 2,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-audio-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 2,
            ..BASE
        },
        Shot {
            name: "options-audio-de-large",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 2,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-social",
            stage: 3,
            launcher_view: 1,
            options_tab: 3,
            ..BASE
        },
        Shot {
            name: "options-social-large",
            stage: 3,
            launcher_view: 1,
            options_tab: 3,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-social-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 3,
            ..BASE
        },
        Shot {
            name: "options-social-de-large",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 3,
            size: (1280., 800.),
            ..BASE
        },
        // The whole page at the design width (960): where long translations elide.
        Shot {
            name: "options-gameplay-long",
            stage: 3,
            launcher_view: 1,
            options_tab: 0,
            size: (960., 1500.),
            ..BASE
        },
        Shot {
            name: "options-display-long",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            size: (960., 1700.),
            ..BASE
        },
        Shot {
            name: "options-social-long",
            stage: 3,
            launcher_view: 1,
            options_tab: 3,
            size: (960., 900.),
            ..BASE
        },
        Shot {
            name: "options-gameplay-tall",
            stage: 3,
            launcher_view: 1,
            options_tab: 0,
            size: (1280., 1500.),
            ..BASE
        },
        Shot {
            name: "options-display-tall",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            size: (1280., 1700.),
            ..BASE
        },
        Shot {
            name: "options-display-tall-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            size: (1280., 1700.),
            ..BASE
        },
        Shot {
            name: "options-social-tall",
            stage: 3,
            launcher_view: 1,
            options_tab: 3,
            size: (1280., 900.),
            ..BASE
        },
        Shot {
            name: "options-dirty",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-dirty-large",
            stage: 3,
            launcher_view: 1,
            options_tab: 0,
            prefs: PrefFix::Dirty,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-dirty-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 2,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-dirty-de-large",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            prefs: PrefFix::Dirty,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-dirty-troubleshooting",
            stage: 3,
            launcher_view: 1,
            options_tab: 5,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-prompt-leave",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            prompt: 1,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-prompt-leave-de-large",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            prompt: 1,
            prefs: PrefFix::Dirty,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-prompt-close",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            prompt: 5,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-prompt-close-de-large",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 2,
            prompt: 5,
            prefs: PrefFix::Dirty,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-prompt-discard",
            stage: 3,
            launcher_view: 1,
            options_tab: 0,
            prompt: 2,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-prompt-reset",
            stage: 3,
            launcher_view: 1,
            options_tab: 2,
            prompt: 3,
            ..BASE
        },
        Shot {
            name: "options-prompt-reset-all-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 2,
            prompt: 4,
            ..BASE
        },
        Shot {
            name: "options-reset-staged",
            stage: 3,
            launcher_view: 1,
            options_tab: 0,
            prefs: PrefFix::Reset,
            ..BASE
        },
        Shot {
            name: "options-dependents-gameplay",
            stage: 3,
            launcher_view: 1,
            options_tab: 0,
            size: (960., 1500.),
            prefs: PrefFix::DependentsOff,
            ..BASE
        },
        Shot {
            name: "options-dependents-display",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            size: (960., 1700.),
            prefs: PrefFix::DependentsOff,
            ..BASE
        },
        Shot {
            name: "options-game-running",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            prefs: PrefFix::Running,
            net: Net::Running,
            ..BASE
        },
        Shot {
            name: "options-game-running-de-large",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 3,
            prefs: PrefFix::Running,
            net: Net::Running,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-settings-unreadable",
            stage: 3,
            launcher_view: 1,
            options_tab: 2,
            prefs: PrefFix::Unreadable,
            ..BASE
        },
        Shot {
            name: "options-save-failed-de",
            stage: 3,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            prefs: PrefFix::SaveFailed,
            ..BASE
        },
        Shot {
            name: "options-saved",
            stage: 3,
            launcher_view: 1,
            options_tab: 1,
            prefs: PrefFix::Saved,
            ..BASE
        },
    ];
    // The English fixtures in LOCALIZED also exist in Russian and Arabic.
    let mut shots = Vec::from(shots);
    let translated: Vec<Shot> = shots
        .iter()
        .filter(|shot| shot.language == 0 && LOCALIZED.contains(&shot.name))
        .flat_map(|shot| {
            [(2, "ru"), (3, "ar")].map(|(language, code)| Shot {
                name: Box::leak(format!("{}-{code}", shot.name).into_boxed_str()),
                language,
                ..shot.clone()
            })
        })
        .collect();
    shots.extend(translated);
    shots.retain(|shot| {
        filters.is_empty() || filters.iter().any(|f| shot.name.contains(f.as_str()))
    });
    let mut selected = Language::English;
    for shot in shots {
        // Only switch when the language changes, like the launcher does.
        let language = Language::from_index(shot.language);
        if language != selected {
            language.select_for_slint();
            app.global::<Theme>()
                .set_joined_script(language.joins_letters());
            app.global::<Locale>().set_rtl(language.is_rtl());
            selected = language;
        }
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
        // Changing the tab closes any question (a `changed` handler): let that run first.
        slint::platform::update_timers_and_animations();
        app.set_options_prompt(shot.prompt);
        app.set_channel(shot.channel);
        app.set_channel_menu_open(shot.menu_open);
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
        let language = Language::from_index(shot.language);
        let patch = shot.patch.status();
        let (patch_text, patch_tone) = text::patch_pill(&patch, language);
        app.set_patch_text(patch_text.into());
        app.set_patch_tone(patch_tone.into());
        app.set_release_text(text::release_label(shot.client_installed.then_some("240117"), language).into());
        let (fact, fact_warn) = text::patch_fact_view(
            &patch,
            version::community_patch_repair_recommended(&patch, true),
            language,
        );
        app.set_patch_fact(fact.into());
        app.set_patch_fact_warn(fact_warn);
        // The anti-cheat fact of the play bar follows the Troubleshooting fixture state.
        let anticheat_ready = !matches!(shot.eac, Eac::NotInstalled | Eac::Failed);
        app.set_anticheat_text(
            text::anticheat_fact("easyanticheat", anticheat_ready, language).into(),
        );
        app.set_anticheat_ready(anticheat_ready);
        app.set_has_test_client(shot.test_client);
        let mut page = shot.net.page();
        shot.update.apply(&mut page);
        shot.rt.apply(&mut page, language);
        let view = page.view();
        let stats = page.stats.unwrap_or_default();
        app.set_game_running(page.game_running);
        let home = text::home_text(&page, language);
        app.set_status_text(home.status.into());
        app.set_launcher_update_text(
            text::launcher_update_notice(&shot.launcher_update, language).into(),
        );
        app.set_launcher_update_enabled(shot.launcher_update.clickable());
        app.set_status_note(home.note.into());
        app.set_status_note_tone(home.note_tone.into());
        app.set_progress(home.progress.unwrap_or(-1.0));
        app.set_play_text(home.primary.into());
        app.set_can_play(home.primary_enabled);
        app.set_secondary_text(home.secondary.into());
        app.set_secondary_enabled(home.secondary_enabled);
        app.set_cancel_available(home.cancel);
        app.set_options_enabled(page.options_enabled());
        app.set_patch_notes_enabled(PATCH_NOTES_ENABLED || shot.patch_notes);
        app.set_patch_notes_available(page.patch_notes.is_some());
        app.set_patch_notes_release(
            page.patch_notes
                .as_ref()
                .map(|notes| notes.release.clone())
                .unwrap_or_default()
                .into(),
        );
        app.set_home_state(match shot.net {
            Net::Online => 0,
            Net::Checking => 1,
            Net::Unavailable => 2,
            Net::Running => 3,
        });
        app.set_home_note(text::home_note(view, language).into());
        app.set_has_stats(page.stats.is_some());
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
        let runtime_status = shot.rt.status();
        let (detail, status, tone) =
            text::runtime_row(Some(&runtime_status), "14.51.36247", language);
        let diagnostics = app.global::<Diagnostics>();
        diagnostics.set_runtime_detail(detail.into());
        diagnostics.set_runtime_status(status.into());
        diagnostics.set_runtime_tone(tone.into());
        let (action, enabled) = text::runtime_action(Some(&runtime_status), page.busy(), language);
        diagnostics.set_runtime_action_text(action.into());
        diagnostics.set_runtime_action_enabled(enabled);
        let (message, is_error) = shot.rt.message(language);
        diagnostics.set_runtime_message(message.into());
        diagnostics.set_runtime_message_error(is_error);
        apply_options_fixtures(&app, &shot, language);
        apply_prefs_fixture(&app, &shot, language);
        // Mock time also drives the radar sweep and pings; 1.13s steps keep the sweep off its start angle.
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1130));
        slint::platform::update_timers_and_animations();
        let pointer = shot.pointer.unwrap_or((-10., -10.));
        app.window()
            .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(pointer.0, pointer.1),
            });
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
