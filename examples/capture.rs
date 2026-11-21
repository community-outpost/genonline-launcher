use generals_online_prototype::{
    Language,
    app_state::{AntiCheat, CommonFixes, FolderSource, Game, IniFix, ReadyItem, ReadyStep},
    detect::Origin,
    diagnostics::{CheckResult, DiagnosticsResult, GraphicsAdapter, NatType, view},
    install::{Finished, LineState},
    integrity::IntegrityResult,
    mapcache,
    options_text::{self, Latest},
    pref_values,
    selfupdate::Notice,
    settings::{
        ini::IniDocument,
        json::GameSettingsFile,
        options::{self, DisplayFacts, Id, Launch, OptionsModel, Page, Scope},
    },
    text, version,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{path::PathBuf, time::Duration};
slint::include_modules!();

#[path = "../tests/it/common/home_fixture.rs"]
mod home_fixture;
use home_fixture::{Eac, Fail, HomeFixture, NEXT_LAUNCHER, Net, PatchFix, Rt, Upd};

/// Setup after the Install click (stages 5 to 7).
#[derive(Clone, Copy, PartialEq)]
enum InstallFix {
    None,
    /// Installing, mid-way: the runtime done, Easy Anti-Cheat running.
    Midway,
    /// Couldn't install: Easy Anti-Cheat failed.
    Failed,
    /// Finished: both games, Easy Anti-Cheat, the Start menu shortcut created.
    Both,
    /// Finished: Generals only, Generals Online Anti-Cheat, no Start menu shortcut, a restart.
    GeneralsOnly,
    /// Finished: both games, but the INI fix failed.
    IniFailed,
}

/// Sets the Installing, Couldn't install or Finished properties of a fixture, as the launcher
/// does (`apply_install`, `install_row`).
fn apply_install_fixture(app: &App, fix: InstallFix, language: Language) {
    let midway = [
        LineState::Done,
        LineState::Working,
        LineState::Waiting,
        LineState::Waiting,
        LineState::Waiting,
    ];
    if fix == InstallFix::Midway {
        let rows: Vec<ReadyRow> = ready_fixture(ReadyFix::EacBoth, language)
            .into_iter()
            .zip(midway)
            .map(|(row, state)| ReadyRow {
                status: text::install_status(state, false, language).into(),
                done: state == LineState::Done,
                state: match state {
                    LineState::Waiting => 1,
                    LineState::Working => 2,
                    LineState::Done => 3,
                    LineState::Failed => 4,
                    LineState::Later => 5,
                    LineState::Skipped => 6,
                },
                ..row
            })
            .collect();
        app.set_ready_steps(ModelRc::new(VecModel::from(rows)));
        app.set_install_item("Easy Anti-Cheat".into());
        app.set_install_fraction(0.3);
    }
    app.set_install_cancelling(false);
    app.set_install_error(if fix == InstallFix::Failed {
        text::install_failure(
            "Easy Anti-Cheat",
            "The Easy Anti-Cheat setup exited with code 1603.",
            language,
        )
        .into()
    } else {
        "".into()
    });
    let finished = match fix {
        InstallFix::Both => Some(Finished {
            start_game: Game::ZeroHour,
            start_menu_shortcut: true,
            games: vec![Game::Generals, Game::ZeroHour],
            anticheat: Some(AntiCheat::Easy),
            restart_required: false,
            zero_hour: None,
            ini_fix_failed: false,
        }),
        InstallFix::GeneralsOnly => Some(Finished {
            start_game: Game::Generals,
            start_menu_shortcut: false,
            games: vec![Game::Generals],
            anticheat: Some(AntiCheat::GeneralsOnline),
            restart_required: true,
            zero_hour: None,
            ini_fix_failed: false,
        }),
        InstallFix::IniFailed => Some(Finished {
            start_game: Game::ZeroHour,
            start_menu_shortcut: true,
            games: vec![Game::Generals, Game::ZeroHour],
            anticheat: Some(AntiCheat::Easy),
            restart_required: false,
            zero_hour: None,
            ini_fix_failed: true,
        }),
        _ => None,
    };
    app.set_finished_lead(
        finished
            .as_ref()
            .map(|f| text::finished_lead(f.start_menu_shortcut, language))
            .unwrap_or_default()
            .into(),
    );
    let chips: Vec<slint::SharedString> = finished
        .as_ref()
        .map(|f| text::finished_chips(f, language))
        .unwrap_or_default()
        .into_iter()
        .map(Into::into)
        .collect();
    app.set_finished_chips(ModelRc::new(VecModel::from(chips)));
    app.set_finished_restart(finished.as_ref().is_some_and(|f| f.restart_required));
    app.set_finished_ini_failed(finished.as_ref().is_some_and(|f| f.ini_fix_failed));
}

/// The games of the setup's Games step.
#[derive(Clone, Copy, PartialEq)]
enum GamesFix {
    /// Zero Hour found on Steam, Generals not found.
    OneMissing,
    /// Generals from the retail disc, Zero Hour from Steam.
    Both,
    /// Neither game found.
    None,
    /// Both found, Generals switched off.
    Skipped,
    /// Zero Hour picked by hand, its cog menu open (with "Use the folder we found").
    Menu,
}

/// What the setup's Ready step lists.
#[derive(Clone, Copy, PartialEq)]
enum ReadyFix {
    /// Easy Anti-Cheat and both games; the Visual C++ runtime still to install (administrator).
    EacBoth,
    /// Generals Online Anti-Cheat and Zero Hour alone; the runtime already installed.
    GoOne,
    /// The upgrade from the Inno install: its all-users pieces (administrator), the launcher.
    Upgrade,
    /// "Fix common problems": write access to the protected Zero Hour folder (administrator).
    FixAccess,
    /// "Fix common problems": the INI fix alone (a writable Zero Hour folder).
    FixIni,
    /// "Fix common problems": write access and the INI fix.
    FixBoth,
    /// "Fix common problems": a protected folder setup cannot open; the INI fix is skipped.
    FixBlocked,
    /// The retail INI check found a changed retail archive on both games: the information line
    /// at the end of the list (S14), next to an INI fix of the Generals folder.
    ArchiveChanged,
}

impl ReadyFix {
    /// What setup found for the "Fix common problems" row; `None` without the row.
    fn fixes(self) -> Option<CommonFixes> {
        let ini = || {
            ["990_Decals.big", "!Early.big", "Data\\INI\\Armor.ini"]
                .iter()
                .map(|name| std::path::Path::new(ZERO_HOUR_FOLDER).join(name))
                .collect::<Vec<_>>()
        };
        let fixes = match self {
            ReadyFix::FixAccess => CommonFixes {
                write_access: vec![Game::Generals, Game::ZeroHour],
                access_folders: vec![GENERALS_FOLDER.into(), ZERO_HOUR_FOLDER.into()],
                ..CommonFixes::default()
            },
            ReadyFix::FixIni => CommonFixes {
                ini: vec![zero_hour_fix(ini()[..1].to_vec(), false)],
                ..CommonFixes::default()
            },
            ReadyFix::FixBoth => CommonFixes {
                write_access: vec![Game::ZeroHour],
                access_folders: vec![ZERO_HOUR_FOLDER.into()],
                ini: vec![zero_hour_fix(ini(), false)],
                ..CommonFixes::default()
            },
            ReadyFix::FixBlocked => CommonFixes {
                ini: vec![zero_hour_fix(ini(), true)],
                ..CommonFixes::default()
            },
            ReadyFix::ArchiveChanged => CommonFixes {
                ini: vec![IniFix {
                    game: Game::Generals,
                    files: vec![std::path::Path::new(GENERALS_FOLDER).join("!Mod.big")],
                    blocked: false,
                }],
                changed_archives: vec![
                    std::path::Path::new(GENERALS_FOLDER).join("INI.big"),
                    std::path::Path::new(ZERO_HOUR_FOLDER).join("INIZH.big"),
                ],
                ..CommonFixes::default()
            },
            _ => return None,
        };
        Some(fixes)
    }
}

/// The retail INI fix of the Zero Hour folder.
fn zero_hour_fix(files: Vec<PathBuf>, blocked: bool) -> IniFix {
    IniFix {
        game: Game::ZeroHour,
        files,
        blocked,
    }
}

const ZERO_HOUR_FOLDER: &str =
    r"C:\Demo\Steam\steamapps\common\Command & Conquer Generals - Zero Hour (screenshot fixture)";
const GENERALS_FOLDER: &str = r"C:\Demo\EA Games\Command and Conquer Generals (screenshot fixture)";

/// The lines of the Ready step for a fixture, as the launcher builds them.
fn ready_fixture(fix: ReadyFix, language: Language) -> Vec<ReadyRow> {
    let step = |item, admin, done| ReadyStep { item, admin, done };
    let steps = match fix {
        ReadyFix::EacBoth => vec![
            step(ReadyItem::Runtime, true, false),
            step(ReadyItem::EasyAntiCheat, true, false),
            step(ReadyItem::Launcher, false, false),
            step(ReadyItem::Game(Game::Generals), false, false),
            step(ReadyItem::Game(Game::ZeroHour), false, false),
        ],
        ReadyFix::GoOne => vec![
            step(ReadyItem::Runtime, false, true),
            step(ReadyItem::Launcher, false, false),
            step(ReadyItem::Game(Game::ZeroHour), false, false),
        ],
        ReadyFix::Upgrade => vec![
            step(ReadyItem::OldLauncher, true, false),
            step(ReadyItem::Launcher, false, false),
        ],
        ReadyFix::FixAccess
        | ReadyFix::FixIni
        | ReadyFix::FixBoth
        | ReadyFix::FixBlocked
        | ReadyFix::ArchiveChanged => {
            let admin = fix.fixes().is_some_and(|f| f.needs_admin());
            vec![
                step(ReadyItem::Runtime, true, false),
                step(ReadyItem::CommonFixes, admin, false),
                step(ReadyItem::EasyAntiCheat, true, false),
                step(ReadyItem::Launcher, false, false),
                step(ReadyItem::Game(Game::Generals), false, false),
                step(ReadyItem::Game(Game::ZeroHour), false, false),
            ]
        }
    };
    steps
        .into_iter()
        .map(|step| {
            let folder = match step.item {
                ReadyItem::Game(Game::Generals) => Some(std::path::Path::new(GENERALS_FOLDER)),
                ReadyItem::Game(Game::ZeroHour) => Some(std::path::Path::new(ZERO_HOUR_FOLDER)),
                _ => None,
            };
            let (name, note, status) = text::ready_line(step, folder, language);
            let note = match (step.item, fix.fixes()) {
                (ReadyItem::CommonFixes, Some(fixes)) => text::common_fixes_note(&fixes, language),
                // As the launcher shows it (`ready_row`): no folder path under a game.
                (ReadyItem::Game(_), _) => String::new(),
                _ => note,
            };
            ReadyRow {
                name: name.into(),
                note: note.into(),
                admin: step.admin,
                status: status.into(),
                done: step.done,
                state: 0,
            }
        })
        .chain(
            fix.fixes()
                .and_then(|fixes| text::changed_archives_line(&fixes.changed_archives, language))
                .map(|(name, note)| ReadyRow {
                    name: name.into(),
                    note: note.into(),
                    admin: false,
                    status: "".into(),
                    done: false,
                    state: 7,
                }),
        )
        .collect()
}

/// The rows of the Games step (Generals, Zero Hour) for a fixture.
fn games_fixture(fix: GamesFix, language: Language) -> Vec<GameRow> {
    let row = |path: &str, source: FolderSource, enabled: bool, can_use_found: bool| {
        let (name, icon) = text::folder_source(source, language);
        GameRow {
            found: true,
            path: path.into(),
            source: name.into(),
            source_icon: icon.into(),
            enabled,
            can_use_found,
        }
    };
    let missing = GameRow {
        found: false,
        path: "".into(),
        source: "".into(),
        source_icon: "".into(),
        enabled: true,
        can_use_found: false,
    };
    let generals = |enabled| {
        row(
            GENERALS_FOLDER,
            FolderSource::Detected(Origin::RetailDisc),
            enabled,
            false,
        )
    };
    let steam = row(
        ZERO_HOUR_FOLDER,
        FolderSource::Detected(Origin::Steam),
        true,
        false,
    );
    match fix {
        GamesFix::OneMissing => vec![missing, steam],
        GamesFix::Both => vec![generals(true), steam],
        GamesFix::None => vec![missing.clone(), missing],
        GamesFix::Skipped => vec![generals(false), steam],
        GamesFix::Menu => vec![
            generals(true),
            row(
                r"D:\Games\Zero Hour (screenshot fixture)",
                FolderSource::Picked,
                true,
                true,
            ),
        ],
    }
}

/// The diagnostics list of the Troubleshooting tab.
#[derive(Clone, Copy, PartialEq)]
enum Diag {
    Idle,
    Running,
    Done,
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

/// Fixtures that are also captured in Russian (`-ru`) and Arabic (`-ar`); the German ones are the
/// hand-written `-de` fixtures below.
const LOCALIZED: &[&str] = &[
    "welcome",
    "game-location",
    "game-location-both",
    "game-location-menu",
    "anticheat",
    "anticheat-terms",
    "anticheat-go",
    "anticheat-go-eos-off",
    "ready",
    "ready-go",
    "ready-privacy",
    "ready-fix-both",
    "ready-fix-blocked",
    "ready-archive-changed",
    "upgrade-welcome",
    "upgrade-ready",
    "installing",
    "declined",
    "declined-failed",
    "finished",
    "finished-generals",
    "launcher-home",
    "launcher-home-generals",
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
    "home-eac-launcher-missing",
    "home-eac-restart",
    "home-launch-error",
    "home-launch-error-long",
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
    "content-eos-p2p",
    "content-eos-p2p-eac",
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
    /// The Ready step's list and whether its privacy policy is unfolded.
    ready: ReadyFix,
    /// Installing, Couldn't install or Finished.
    install: InstallFix,
    privacy_open: bool,
    /// Setup upgrades an old launcher (Welcome › Upgrade, no shortcut switches).
    upgrade: bool,
    error: &'static str,
    launcher_view: i32,
    options_tab: i32,
    /// Options › About: the license whose text is open (`licenses::Notice::ALL` index), or -1.
    about_view: i32,
    /// The question open in the Options action bar (0 none, 1 leave, 2 discard, 3 reset page,
    /// 4 reset all, 5 close the window).
    prompt: i32,
    channel: i32,
    /// The game selected in the rail (0 Zero Hour, 1 Generals).
    game: i32,
    /// State of the Gameplay, Display, Audio and Social pages.
    prefs: PrefFix,
    /// The games of the game-location page (the Games step).
    games: GamesFix,
    /// The anti-cheat step: the card picked (0 Easy Anti-Cheat, 1 Generals Online Anti-Cheat),
    /// the Easy Anti-Cheat terms accepted and unfolded.
    anticheat: i32,
    eac_accepted: bool,
    eac_terms_open: bool,
    /// The "EOS P2P" switch of the anti-cheat step and of Options (Easy Anti-Cheat shows it on).
    eos_p2p: bool,
    /// Options › Content & plugins › Anti-cheat with both providers and the renamed client: the
    /// provider in use (0 Easy Anti-Cheat, 1 Generals Online Anti-Cheat); -1 hides the section.
    options_anticheat: i32,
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
    /// The failure shown in the notice area of the home.
    fail: Fail,
    /// The Easy Anti-Cheat launcher file is not in the game folder.
    eac_launcher_missing: bool,
    /// The pointer rests here (logical pixels) while the shot is taken, to show a hover state.
    pointer: Option<(f32, f32)>,
    size: (f32, f32),
}

const BASE: Shot = Shot {
    name: "",
    stage: 0,
    language: 0,
    ready: ReadyFix::EacBoth,
    install: InstallFix::None,
    privacy_open: false,
    upgrade: false,
    error: "",
    launcher_view: 0,
    options_tab: 1,
    about_view: -1,
    prompt: 0,
    channel: 0,
    game: 0,
    prefs: PrefFix::Clean,
    games: GamesFix::OneMissing,
    anticheat: 0,
    eac_accepted: false,
    eac_terms_open: false,
    eos_p2p: true,
    options_anticheat: -1,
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
    fail: Fail::None,
    eac_launcher_missing: false,
    pointer: None,
    size: (1120., 700.),
};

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
    if shot.options_anticheat >= 0 {
        content.set_anticheat_options(ModelRc::new(VecModel::from(vec![
            slint::SharedString::from("Easy Anti-Cheat"),
            slint::SharedString::from("GenOnline Anti-Cheat"),
        ])));
        content.set_anticheat_index(shot.options_anticheat);
        content.set_eos_p2p_shown(true);
        content.set_eos_p2p_locked(shot.options_anticheat == 0);
        content.set_eos_p2p(shot.eos_p2p || shot.options_anticheat == 0);
    }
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
    // Setup: English is the detected Windows language; the sidebar shows the real version.
    app.set_detected_language(0);
    app.set_launcher_version(env!("CARGO_PKG_VERSION").into());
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
            name: "game-location-both",
            stage: 1,
            games: GamesFix::Both,
            ..BASE
        },
        Shot {
            name: "game-location-error",
            stage: 1,
            error: "The Generals folder must contain generals.exe and INI.big.",
            ..BASE
        },
        Shot {
            name: "game-location-none-found",
            stage: 1,
            games: GamesFix::None,
            ..BASE
        },
        Shot {
            name: "game-location-skipped",
            stage: 1,
            games: GamesFix::Skipped,
            ..BASE
        },
        Shot {
            name: "game-location-menu",
            stage: 1,
            games: GamesFix::Menu,
            ..BASE
        },
        Shot {
            name: "game-location-de",
            stage: 1,
            language: 1,
            ..BASE
        },
        Shot {
            name: "game-location-menu-de",
            stage: 1,
            language: 1,
            games: GamesFix::Menu,
            ..BASE
        },
        Shot {
            name: "game-location-none-found-de",
            stage: 1,
            language: 1,
            games: GamesFix::None,
            ..BASE
        },
        Shot {
            name: "anticheat",
            stage: 2,
            ..BASE
        },
        Shot {
            name: "anticheat-terms",
            stage: 2,
            eac_accepted: true,
            eac_terms_open: true,
            ..BASE
        },
        Shot {
            name: "anticheat-go",
            stage: 2,
            anticheat: 1,
            ..BASE
        },
        Shot {
            name: "anticheat-go-eos-off",
            stage: 2,
            anticheat: 1,
            eos_p2p: false,
            ..BASE
        },
        Shot {
            name: "anticheat-de",
            stage: 2,
            language: 1,
            ..BASE
        },
        Shot {
            name: "anticheat-terms-de",
            stage: 2,
            language: 1,
            eac_accepted: true,
            eac_terms_open: true,
            ..BASE
        },
        Shot {
            name: "anticheat-go-de",
            stage: 2,
            language: 1,
            anticheat: 1,
            ..BASE
        },
        Shot {
            name: "ready",
            stage: 3,
            games: GamesFix::Both,
            eac_accepted: true,
            ..BASE
        },
        Shot {
            name: "ready-go",
            stage: 3,
            anticheat: 1,
            ready: ReadyFix::GoOne,
            ..BASE
        },
        Shot {
            name: "ready-privacy",
            stage: 3,
            games: GamesFix::Both,
            eac_accepted: true,
            privacy_open: true,
            ..BASE
        },
        Shot {
            name: "ready-fix-access",
            stage: 3,
            games: GamesFix::Both,
            eac_accepted: true,
            ready: ReadyFix::FixAccess,
            ..BASE
        },
        Shot {
            name: "ready-fix-ini",
            stage: 3,
            games: GamesFix::Both,
            eac_accepted: true,
            ready: ReadyFix::FixIni,
            ..BASE
        },
        Shot {
            name: "ready-fix-both",
            stage: 3,
            games: GamesFix::Both,
            eac_accepted: true,
            ready: ReadyFix::FixBoth,
            ..BASE
        },
        Shot {
            name: "ready-fix-blocked",
            stage: 3,
            games: GamesFix::Both,
            eac_accepted: true,
            ready: ReadyFix::FixBlocked,
            ..BASE
        },
        Shot {
            name: "ready-archive-changed",
            stage: 3,
            games: GamesFix::Both,
            eac_accepted: true,
            ready: ReadyFix::ArchiveChanged,
            ..BASE
        },
        Shot {
            name: "ready-fix-both-de",
            stage: 3,
            language: 1,
            games: GamesFix::Both,
            eac_accepted: true,
            ready: ReadyFix::FixBoth,
            ..BASE
        },
        Shot {
            name: "finished-ini-failed",
            stage: 6,
            install: InstallFix::IniFailed,
            ..BASE
        },
        Shot {
            name: "upgrade-welcome",
            upgrade: true,
            ..BASE
        },
        Shot {
            name: "upgrade-ready",
            stage: 3,
            ready: ReadyFix::Upgrade,
            upgrade: true,
            ..BASE
        },
        Shot {
            name: "upgrade-ready-de",
            stage: 3,
            language: 1,
            ready: ReadyFix::Upgrade,
            upgrade: true,
            privacy_open: true,
            ..BASE
        },
        Shot {
            name: "ready-error",
            stage: 3,
            anticheat: 1,
            ready: ReadyFix::GoOne,
            error: "The Generals folder must contain generals.exe and INI.big.",
            ..BASE
        },
        Shot {
            name: "installing",
            stage: 5,
            install: InstallFix::Midway,
            ..BASE
        },
        Shot {
            name: "installing-de",
            stage: 5,
            language: 1,
            install: InstallFix::Midway,
            ..BASE
        },
        Shot {
            name: "declined",
            stage: 7,
            ..BASE
        },
        Shot {
            name: "declined-de",
            stage: 7,
            language: 1,
            ..BASE
        },
        Shot {
            name: "declined-failed",
            stage: 7,
            install: InstallFix::Failed,
            ..BASE
        },
        Shot {
            name: "declined-failed-de",
            stage: 7,
            language: 1,
            install: InstallFix::Failed,
            ..BASE
        },
        Shot {
            name: "finished",
            stage: 6,
            install: InstallFix::Both,
            ..BASE
        },
        Shot {
            name: "finished-de",
            stage: 6,
            language: 1,
            install: InstallFix::Both,
            ..BASE
        },
        Shot {
            name: "finished-generals",
            stage: 6,
            install: InstallFix::GeneralsOnly,
            ..BASE
        },
        Shot {
            name: "finished-generals-de",
            stage: 6,
            language: 1,
            install: InstallFix::GeneralsOnly,
            ..BASE
        },
        Shot {
            name: "ready-de",
            stage: 3,
            language: 1,
            games: GamesFix::Both,
            eac_accepted: true,
            ..BASE
        },
        Shot {
            name: "ready-go-de",
            stage: 3,
            language: 1,
            anticheat: 1,
            ready: ReadyFix::GoOne,
            ..BASE
        },
        Shot {
            name: "ready-privacy-de",
            stage: 3,
            language: 1,
            games: GamesFix::Both,
            eac_accepted: true,
            privacy_open: true,
            ..BASE
        },
        Shot {
            name: "launcher-home",
            stage: 4,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "launcher-home-de",
            stage: 4,
            language: 1,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "launcher-home-test",
            stage: 4,
            channel: 1,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "launcher-home-large",
            stage: 4,
            update: Upd::Available,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "launcher-home-ready",
            stage: 4,
            ..BASE
        },
        Shot {
            name: "launcher-home-generals",
            stage: 4,
            game: 1,
            ..BASE
        },
        Shot {
            name: "launcher-home-test-channel",
            stage: 4,
            channel: 1,
            ..BASE
        },
        Shot {
            name: "launcher-home-running",
            stage: 4,
            net: Net::Running,
            ..BASE
        },
        Shot {
            name: "launcher-home-checking",
            stage: 4,
            net: Net::Checking,
            ..BASE
        },
        Shot {
            name: "launcher-home-offline",
            stage: 4,
            net: Net::Unavailable,
            ..BASE
        },
        Shot {
            name: "launcher-home-offline-de",
            stage: 4,
            language: 1,
            net: Net::Unavailable,
            ..BASE
        },
        Shot {
            name: "launcher-home-running-de",
            stage: 4,
            language: 1,
            net: Net::Running,
            ..BASE
        },
        Shot {
            name: "launcher-home-ready-de",
            stage: 4,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-checking",
            stage: 4,
            update: Upd::Checking,
            ..BASE
        },
        Shot {
            name: "update-available",
            stage: 4,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "update-available-de",
            stage: 4,
            update: Upd::Available,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-downloading",
            stage: 4,
            update: Upd::Downloading,
            ..BASE
        },
        Shot {
            name: "update-downloading-de",
            stage: 4,
            update: Upd::Downloading,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-downloading-large",
            stage: 4,
            update: Upd::Downloading,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "update-verifying",
            stage: 4,
            update: Upd::Verifying,
            ..BASE
        },
        Shot {
            name: "update-permission",
            stage: 4,
            update: Upd::Permission,
            ..BASE
        },
        Shot {
            name: "update-applying",
            stage: 4,
            update: Upd::Applying,
            ..BASE
        },
        Shot {
            name: "update-applying-de",
            stage: 4,
            update: Upd::Applying,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-rolled-back",
            stage: 4,
            update: Upd::RolledBack,
            ..BASE
        },
        Shot {
            name: "update-rolled-back-de",
            stage: 4,
            update: Upd::RolledBack,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-download-failed",
            stage: 4,
            update: Upd::DownloadFailed,
            ..BASE
        },
        Shot {
            name: "update-recovery",
            stage: 4,
            update: Upd::Recovery,
            ..BASE
        },
        Shot {
            name: "update-recovery-de",
            stage: 4,
            update: Upd::Recovery,
            language: 1,
            ..BASE
        },
        Shot {
            name: "update-service-down",
            stage: 4,
            update: Upd::ServiceDown,
            ..BASE
        },
        Shot {
            name: "update-up-to-date",
            stage: 4,
            update: Upd::UpToDate,
            ..BASE
        },
        Shot {
            name: "launcher-options-display",
            stage: 4,
            launcher_view: 1,
            ..BASE
        },
        Shot {
            name: "launcher-options-content",
            stage: 4,
            launcher_view: 1,
            options_tab: 4,
            ..BASE
        },
        Shot {
            name: "content-eos-p2p",
            stage: 4,
            launcher_view: 1,
            options_tab: 4,
            options_anticheat: 1,
            eos_p2p: false,
            ..BASE
        },
        Shot {
            name: "content-eos-p2p-eac",
            stage: 4,
            launcher_view: 1,
            options_tab: 4,
            options_anticheat: 0,
            ..BASE
        },
        Shot {
            name: "content-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 4,
            ..BASE
        },
        Shot {
            name: "home-launcher-update",
            stage: 4,
            launcher_update: Notice::Available(NEXT_LAUNCHER),
            ..BASE
        },
        Shot {
            name: "home-launcher-update-de",
            stage: 4,
            language: 1,
            launcher_update: Notice::Available(NEXT_LAUNCHER),
            ..BASE
        },
        Shot {
            name: "home-launcher-update-downloading",
            stage: 4,
            launcher_update: Notice::Downloading {
                version: NEXT_LAUNCHER,
                percent: 42,
            },
            ..BASE
        },
        Shot {
            name: "home-patch-repair",
            stage: 4,
            patch: PatchFix::Missing,
            ..BASE
        },
        Shot {
            name: "home-patch-repair-de",
            stage: 4,
            language: 1,
            patch: PatchFix::Unrecognized,
            ..BASE
        },
        Shot {
            name: "home-patch-repair-update-available",
            stage: 4,
            patch: PatchFix::Missing,
            update: Upd::Available,
            ..BASE
        },
        // The sandbox state: update available, anti-cheat not installed, Community Patch missing,
        // no test client.
        Shot {
            name: "home-bar-warnings",
            stage: 4,
            update: Upd::Available,
            patch: PatchFix::Missing,
            eac: Eac::NotInstalled,
            test_client: false,
            client_installed: false,
            ..BASE
        },
        Shot {
            name: "home-bar-warnings-de",
            stage: 4,
            language: 1,
            update: Upd::Available,
            patch: PatchFix::Unrecognized,
            eac: Eac::NotInstalled,
            test_client: false,
            client_installed: false,
            ..BASE
        },
        // Anti-cheat service missing only: one amber row and a notice with the install button.
        Shot {
            name: "home-eac-missing",
            stage: 4,
            eac: Eac::NotInstalled,
            ..BASE
        },
        // The service is installed but the launcher file is not in the game folder: Play would
        // fail with "was not found", so the row and the notice say so before it does.
        Shot {
            name: "home-eac-launcher-missing",
            stage: 4,
            eac_launcher_missing: true,
            ..BASE
        },
        Shot {
            name: "home-eac-restart",
            stage: 4,
            eac: Eac::Restart,
            ..BASE
        },
        // The launch failed with a long operating system message: the notice wraps it.
        Shot {
            name: "home-launch-error",
            stage: 4,
            fail: Fail::Launch,
            ..BASE
        },
        // A message longer than the panel: the notice area scrolls.
        Shot {
            name: "home-launch-error-long",
            stage: 4,
            fail: Fail::LaunchLong,
            ..BASE
        },
        Shot {
            name: "home-channel-error",
            stage: 4,
            fail: Fail::Channel,
            ..BASE
        },
        // The patch notes switch forced on: the tab bar appears under the title bar.
        Shot {
            name: "home-patch-notes",
            stage: 4,
            patch_notes: true,
            ..BASE
        },
        Shot {
            name: "home-patch-notes-warnings",
            stage: 4,
            patch_notes: true,
            update: Upd::Available,
            patch: PatchFix::Missing,
            eac: Eac::NotInstalled,
            ..BASE
        },
        Shot {
            name: "options-patch-notes",
            stage: 4,
            patch_notes: true,
            launcher_view: 1,
            options_tab: 0,
            ..BASE
        },
        // The window controls with the pointer over them (top-right corner).
        Shot {
            name: "caption-close-hover",
            stage: 4,
            pointer: Some((940., 16.)),
            ..BASE
        },
        Shot {
            name: "caption-minimize-hover",
            stage: 4,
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
            stage: 4,
            launcher_view: 1,
            options_tab: 4,
            patch: PatchFix::Missing,
            ..BASE
        },
        Shot {
            name: "content-patch-repair-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 4,
            patch: PatchFix::Unrecognized,
            ..BASE
        },
        Shot {
            name: "content-large",
            stage: 4,
            launcher_view: 1,
            options_tab: 4,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "about",
            stage: 4,
            launcher_view: 1,
            options_tab: 6,
            ..BASE
        },
        Shot {
            name: "about-license",
            stage: 4,
            launcher_view: 1,
            options_tab: 6,
            about_view: 1,
            ..BASE
        },
        Shot {
            name: "about-ar",
            stage: 4,
            launcher_view: 1,
            options_tab: 6,
            language: 3,
            ..BASE
        },
        Shot {
            name: "about-packages",
            stage: 4,
            launcher_view: 1,
            options_tab: 6,
            about_view: 5,
            ..BASE
        },
        Shot {
            name: "troubleshooting-running",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            diag: Diag::Running,
            ..BASE
        },
        Shot {
            name: "troubleshooting-results",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            diag: Diag::Done,
            ..BASE
        },
        Shot {
            name: "troubleshooting-results-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            diag: Diag::Done,
            ..BASE
        },
        Shot {
            name: "troubleshooting-results-large",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            diag: Diag::Done,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "launcher-options-large",
            stage: 4,
            launcher_view: 1,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-eac-missing",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            net: Net::Unavailable,
            eac: Eac::NotInstalled,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-eac-busy",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            eac: Eac::Busy,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-eac-restart",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            eac: Eac::Restart,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-eac-error-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            eac: Eac::Failed,
            eac_error: true,
            ..BASE
        },
        Shot {
            name: "home-runtime-missing",
            stage: 4,
            rt: Rt::Missing,
            ..BASE
        },
        Shot {
            name: "home-runtime-missing-de",
            stage: 4,
            language: 1,
            rt: Rt::Missing,
            ..BASE
        },
        Shot {
            name: "home-runtime-outdated",
            stage: 4,
            rt: Rt::Outdated,
            ..BASE
        },
        Shot {
            name: "home-runtime-failed",
            stage: 4,
            rt: Rt::MissingFailed,
            ..BASE
        },
        Shot {
            name: "home-runtime-failed-de",
            stage: 4,
            language: 1,
            rt: Rt::MissingFailed,
            ..BASE
        },
        Shot {
            name: "home-runtime-downloading",
            stage: 4,
            rt: Rt::Downloading,
            ..BASE
        },
        Shot {
            name: "home-runtime-permission-de",
            stage: 4,
            language: 1,
            rt: Rt::Permission,
            ..BASE
        },
        Shot {
            name: "home-runtime-applying",
            stage: 4,
            rt: Rt::Applying,
            ..BASE
        },
        Shot {
            name: "home-runtime-update-available",
            stage: 4,
            rt: Rt::Missing,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "home-runtime-update-available-de",
            stage: 4,
            language: 1,
            rt: Rt::Missing,
            update: Upd::Available,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-missing",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::Missing,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-outdated-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::Outdated,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-failed",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::MissingFailed,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-cancelled-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::MissingCancelled,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-restart",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            rt: Rt::RestartNote,
            ..BASE
        },
        Shot {
            name: "launcher-options-troubleshooting-runtime-present-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 5,
            ..BASE
        },
        Shot {
            name: "options-gameplay",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            ..BASE
        },
        Shot {
            name: "options-gameplay-large",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-gameplay-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 0,
            ..BASE
        },
        Shot {
            name: "options-gameplay-de-large",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 0,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-display",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            ..BASE
        },
        Shot {
            name: "options-display-large",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-display-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            ..BASE
        },
        Shot {
            name: "options-display-de-large",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-audio",
            stage: 4,
            launcher_view: 1,
            options_tab: 2,
            ..BASE
        },
        Shot {
            name: "options-audio-large",
            stage: 4,
            launcher_view: 1,
            options_tab: 2,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-audio-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 2,
            ..BASE
        },
        Shot {
            name: "options-audio-de-large",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 2,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-social",
            stage: 4,
            launcher_view: 1,
            options_tab: 3,
            ..BASE
        },
        Shot {
            name: "options-social-large",
            stage: 4,
            launcher_view: 1,
            options_tab: 3,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-social-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 3,
            ..BASE
        },
        Shot {
            name: "options-social-de-large",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 3,
            size: (1280., 800.),
            ..BASE
        },
        // The whole page at the design width (1120): where long translations elide.
        Shot {
            name: "options-gameplay-long",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            size: (1120., 1500.),
            ..BASE
        },
        Shot {
            name: "options-display-long",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            size: (1120., 1700.),
            ..BASE
        },
        Shot {
            name: "options-social-long",
            stage: 4,
            launcher_view: 1,
            options_tab: 3,
            size: (1120., 900.),
            ..BASE
        },
        Shot {
            name: "options-gameplay-tall",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            size: (1280., 1500.),
            ..BASE
        },
        Shot {
            name: "options-display-tall",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            size: (1280., 1700.),
            ..BASE
        },
        Shot {
            name: "options-display-tall-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            size: (1280., 1700.),
            ..BASE
        },
        Shot {
            name: "options-social-tall",
            stage: 4,
            launcher_view: 1,
            options_tab: 3,
            size: (1280., 900.),
            ..BASE
        },
        Shot {
            name: "options-dirty",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-dirty-large",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            prefs: PrefFix::Dirty,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-dirty-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 2,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-dirty-de-large",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            prefs: PrefFix::Dirty,
            size: (1280., 800.),
            ..BASE
        },
        Shot {
            name: "options-dirty-troubleshooting",
            stage: 4,
            launcher_view: 1,
            options_tab: 5,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-prompt-leave",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            prompt: 1,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-prompt-leave-de-large",
            stage: 4,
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
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            prompt: 5,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-prompt-close-de-large",
            stage: 4,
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
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            prompt: 2,
            prefs: PrefFix::Dirty,
            ..BASE
        },
        Shot {
            name: "options-prompt-reset",
            stage: 4,
            launcher_view: 1,
            options_tab: 2,
            prompt: 3,
            ..BASE
        },
        Shot {
            name: "options-prompt-reset-all-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 2,
            prompt: 4,
            ..BASE
        },
        Shot {
            name: "options-reset-staged",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            prefs: PrefFix::Reset,
            ..BASE
        },
        Shot {
            name: "options-dependents-gameplay",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            size: (1120., 1500.),
            prefs: PrefFix::DependentsOff,
            ..BASE
        },
        Shot {
            name: "options-dependents-display",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            size: (1120., 1700.),
            prefs: PrefFix::DependentsOff,
            ..BASE
        },
        Shot {
            name: "options-game-running",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            prefs: PrefFix::Running,
            net: Net::Running,
            ..BASE
        },
        Shot {
            name: "options-game-running-de-large",
            stage: 4,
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
            stage: 4,
            launcher_view: 1,
            options_tab: 2,
            prefs: PrefFix::Unreadable,
            ..BASE
        },
        Shot {
            name: "options-save-failed-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            prefs: PrefFix::SaveFailed,
            ..BASE
        },
        Shot {
            name: "options-saved",
            stage: 4,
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
        let rows = ready_fixture(shot.ready, Language::from_index(shot.language));
        app.set_needs_admin(rows.iter().any(|row| row.admin && !row.done));
        app.set_ready_steps(ModelRc::new(VecModel::from(rows)));
        apply_install_fixture(&app, shot.install, Language::from_index(shot.language));
        app.set_privacy_open(shot.privacy_open);
        // The launcher offers no shortcut switches exactly on an upgrade.
        app.set_offer_shortcuts(!shot.upgrade);
        app.set_error_message(shot.error.into());
        app.set_launcher_view(shot.launcher_view);
        app.set_options_tab(shot.options_tab);
        // Changing the tab closes any question (a `changed` handler): let that run first.
        slint::platform::update_timers_and_animations();
        app.set_options_prompt(shot.prompt);
        apply_about(&app, shot.about_view);
        app.set_channel(shot.channel);
        app.set_game(shot.game);
        app.set_games(ModelRc::new(VecModel::from(games_fixture(
            shot.games,
            Language::from_index(shot.language),
        ))));
        app.set_game_menu(if shot.games == GamesFix::Menu { 1 } else { -1 });
        app.set_setup_anticheat(shot.anticheat);
        app.set_eac_terms_accepted(shot.eac_accepted);
        app.set_eac_terms_open(shot.eac_terms_open);
        app.set_setup_eos_p2p(shot.eos_p2p);
        app.set_exe_text("240117".into());
        app.set_exe_tone("green".into());
        let language = Language::from_index(shot.language);
        let patch = shot.patch.status();
        let (patch_text, patch_tone) = text::patch_pill(&patch, language);
        app.set_patch_text(patch_text.into());
        app.set_patch_tone(patch_tone.into());
        let fixture = HomeFixture {
            language,
            net: shot.net,
            update: shot.update,
            rt: shot.rt,
            eac: shot.eac,
            patch: shot.patch,
            fail: shot.fail,
            eac_launcher_missing: shot.eac_launcher_missing,
            test_client: shot.test_client,
            client_installed: shot.client_installed,
            launcher_update: shot.launcher_update,
            patch_notes: shot.patch_notes,
        };
        let page = home_fixture::apply_home(&app, &fixture);
        let (detail, status, tone) = text::network_row(&page, language);
        app.set_net_detail(detail.into());
        app.set_net_status(status.into());
        app.set_net_tone(tone.into());
        let eac_status = fixture.eac_status();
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

/// Options › About as `options_ui::wire_about` fills it, with license `view` open (-1 none).
fn apply_about(app: &App, view: i32) {
    use generals_online_prototype::licenses;
    let about = app.global::<About>();
    about.set_version(env!("CARGO_PKG_VERSION").into());
    about.set_packages(licenses::rust_package_count() as i32);
    let lines: Vec<slint::SharedString> = licenses::Notice::from_index(view)
        .map(|notice| notice.lines().into_iter().map(Into::into).collect())
        .unwrap_or_default();
    about.set_lines(ModelRc::new(VecModel::from(lines)));
    about.set_viewing(view);
}
