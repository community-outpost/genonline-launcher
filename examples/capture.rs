use genonline_launcher::ui::*;
use genonline_launcher::{
    Language,
    diagnostics::{CheckResult, DiagnosticsResult, NatType, view},
    game::detect::Origin,
    game::steam_download::{Progress, ProgressStep},
    game::version,
    launcher::app_state::{
        AntiCheat, CommonFixes, FolderSource, Game, IniFix, ReadyItem, ReadyStep, SteamStep,
    },
    launcher::install::{Detail, Finished, LineState},
    online::patch_notes_feed,
    platform::system::GraphicsAdapter,
    pref_values,
    settings::{
        ini::IniDocument,
        json::GameSettingsFile,
        options::{self, DisplayFacts, Id, Launch, OptionsModel, Page, Scope},
    },
    text,
    text::options_text::{self, Latest},
    tr,
    updater::selfupdate::Notice,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{path::PathBuf, time::Duration};

#[path = "../tests/it/common/home_fixture.rs"]
mod home_fixture;
use home_fixture::{Eac, Fail, HomeFixture, NEXT_LAUNCHER, Net, PatchFix, Rt};

/// Setup after the Install click (stages 5 to 7).
#[derive(Clone, Copy, PartialEq)]
enum InstallFix {
    None,
    /// Installing, mid-way: the runtime done, Easy Anti-Cheat running.
    Midway,
    /// Could not install: Easy Anti-Cheat failed.
    Failed,
    /// Finished: both games, Easy Anti-Cheat, the Start menu shortcut created.
    Both,
    /// Finished: Generals only, Generals Online Anti-Cheat, no Start menu shortcut, a restart.
    GeneralsOnly,
    /// Finished: both games, but the INI fix failed.
    IniFailed,
}

/// Sets the Installing, Could not install or Finished properties of a fixture, as the launcher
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
        app.set_install_detail(
            text::install_detail(
                Detail::Downloading {
                    received: 11_500_000,
                    total: 38_000_000,
                    speed: 3_200_000,
                },
                language,
            )
            .into(),
        );
        app.set_install_fraction(0.3);
    }
    app.set_install_cancelling(false);
    app.set_install_error(if fix == InstallFix::Failed {
        format!(
            "{}
{}",
            text::install_failure(
                "Easy Anti-Cheat",
                "The Easy Anti-Cheat setup exited with code 1603.",
                language,
            ),
            text::install_next_action(None, language)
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
            runtime_failed: false,
            eac_failed: false,
        }),
        InstallFix::GeneralsOnly => Some(Finished {
            start_game: Game::Generals,
            start_menu_shortcut: false,
            games: vec![Game::Generals],
            anticheat: Some(AntiCheat::GeneralsOnline),
            restart_required: true,
            zero_hour: None,
            ini_fix_failed: false,
            runtime_failed: false,
            eac_failed: false,
        }),
        InstallFix::IniFailed => Some(Finished {
            start_game: Game::ZeroHour,
            start_menu_shortcut: true,
            games: vec![Game::Generals, Game::ZeroHour],
            anticheat: Some(AntiCheat::Easy),
            restart_required: false,
            zero_hour: None,
            ini_fix_failed: true,
            runtime_failed: false,
            eac_failed: true,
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

/// The Steam download of the Games step, offered where the platform profile names a SteamCMD.
#[derive(Clone, Copy, PartialEq)]
enum SteamFix {
    Off,
    /// The cards of missing games offer Download from Steam beside Browse.
    Offered,
    /// The Steam dialog is open mid-download.
    Downloading,
}

fn steam_fixture(fix: SteamFix, language: Language) -> SteamView {
    if fix != SteamFix::Downloading {
        return SteamView::default();
    }
    let progress = Progress {
        step: ProgressStep::Downloading,
        done: 1_205_862_400,
        total: 3_042_652_651,
    };
    let step = SteamStep::Working(progress);
    let (status, detail) = text::steam_status(&step, "player", "Rosetta 2", language);
    SteamView {
        open: true,
        status: status.into(),
        detail: detail.into(),
        fraction: progress.fraction().unwrap_or(-1.0),
        running: true,
        account: "player".into(),
        folder: "/Users/player/Library/Application Support/Generals Online/genonline/Command & Conquer Generals - Zero Hour (screenshot fixture)".into(),
        ..SteamView::default()
    }
}

/// What the setup's Ready step lists.
#[derive(Clone, Copy, PartialEq)]
enum ReadyFix {
    /// Easy Anti-Cheat and both games, with the Visual C++ runtime still to install (administrator).
    EacBoth,
    /// Generals Online Anti-Cheat and Zero Hour alone, with the runtime already installed.
    GoOne,
    /// The upgrade from the Inno install: its all-users pieces (administrator), the launcher.
    Upgrade,
    /// "Fix common problems": write access to the protected Zero Hour folder (administrator).
    FixAccess,
    /// "Fix common problems": the INI fix alone (a writable Zero Hour folder).
    FixIni,
    /// "Fix common problems": write access and the INI fix.
    FixBoth,
    /// "Fix common problems": a protected folder setup cannot open, so the INI fix is skipped.
    FixBlocked,
    /// The retail INI check found a changed retail archive on both games: the information line
    /// at the end of the list, next to an INI fix of the Generals folder.
    ArchiveChanged,
}

impl ReadyFix {
    /// What setup found for the "Fix common problems" row, or `None` without the row.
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

/// Fixtures that are also captured in Russian (`-ru`) and Arabic (`-ar`). The German ones are the hand-written `-de` fixtures below.
const LOCALIZED: &[&str] = &[
    "welcome",
    "agreement",
    "game-location",
    "game-location-both",
    "game-location-menu",
    "game-location-steam",
    "game-location-steam-download",
    "anticheat",
    "anticheat-none",
    "anticheat-go",
    "anticheat-go-eos-off",
    "ready",
    "ready-go",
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
    "store",
    "launcher-home-mod",
    "launcher-home-mods",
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
    "home-launch-error-anticheat",
    "launcher-home-starting",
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
    /// Installing, Could not install or Finished.
    install: InstallFix,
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
    /// Every page in its other view: Replays and Installed as thumbnails, Maps and the catalog
    /// as a list.
    flip_views: bool,
    /// The game selected in the rail (0 Zero Hour, 1 Generals).
    game: i32,
    /// State of the Gameplay, Display, Audio and Social pages.
    prefs: PrefFix,
    /// The games of the game-location page (the Games step).
    games: GamesFix,
    steam: SteamFix,
    /// The anti-cheat step: the card picked (0 Easy Anti-Cheat, 1 Generals Online Anti-Cheat),
    /// the Easy Anti-Cheat terms accepted and unfolded.
    anticheat: i32,
    /// The "EOS P2P" switch of the anti-cheat step and of Options (Easy Anti-Cheat shows it on).
    eos_p2p: bool,
    /// Options › Content & plugins › Anti-cheat with both providers and the renamed client: the
    /// provider in use (0 Easy Anti-Cheat, 1 Generals Online Anti-Cheat), and -1 hides the section.
    options_anticheat: i32,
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
    /// The newest note of the website's feed on the home card (`SAMPLE_NOTE`).
    feed_note: bool,
    /// The online client is installed (its release shows in the version picker).
    client_installed: bool,
    /// The failure shown on the line under the home's button.
    fail: Fail,
    /// The game was started and its window is not visible yet (with `Net::Running`).
    starting: Option<text::Starting>,
    /// The Easy Anti-Cheat launcher file is not in the game folder.
    eac_launcher_missing: bool,
    /// The standard playset is active (the Playsets page mutes its switches), else "Playset 2".
    standard_playset: bool,
    /// Your mods on the Playsets page (some on, one off, one missing), and the home's note.
    mods: bool,
    /// Community mods on the Playsets page (a mod with an add-on under it, a patch, a gone entry)
    /// while an install runs.
    community: bool,
    /// Fake catalog cards for the mod store, with an install running.
    browsing: bool,
    /// Two installed mods in the rail under Zero Hour, the first one played, with its add-ons.
    playing_mod: bool,
    /// The pointer rests here (logical pixels) while the shot is taken, to show a hover state.
    pointer: Option<(f32, f32)>,
    size: (f32, f32),
}

const SAMPLE_NOTE: &str = r#"{ "notes": [ {
  "id": "100126", "date": "2026-10-01T00:00:00.000Z", "title": "Patch 100126: Faster lobbies",
  "url": "https://www.generals.online/updates/100126",
  "intro": "This update speeds up matchmaking and fixes several desyncs.",
  "sections": [
    { "heading": "Multiplayer", "changes": [
      { "type": "new", "text": "Rejoin a running match after a disconnect." },
      { "type": "improved", "text": "Lobbies list loads twice as fast on slow links." },
      { "type": "fixed", "text": "A desync when two players sold the same building.",
        "code": "netDesyncCheck = true\nnetDesyncFrames = 30" } ] },
    { "heading": "Interface", "changes": [
      { "type": "changed", "text": "The chat box keeps its history between matches." },
      { "type": "fixed", "text": "The minimap no longer flickers in windowed mode." } ] } ] } ] }"#;

const BASE: Shot = Shot {
    name: "",
    stage: 0,
    language: 0,
    ready: ReadyFix::EacBoth,
    install: InstallFix::None,
    upgrade: false,
    error: "",
    launcher_view: 0,
    options_tab: 1,
    about_view: -1,
    prompt: 0,
    channel: 0,
    flip_views: false,
    game: 0,
    prefs: PrefFix::Clean,
    games: GamesFix::OneMissing,
    steam: SteamFix::Off,
    anticheat: 0,
    eos_p2p: true,
    options_anticheat: -1,
    net: Net::Online,
    eac: Eac::Installed,
    rt: Rt::Present,
    eac_error: false,
    diag: Diag::Idle,
    patch: PatchFix::Recognized,
    launcher_update: Notice::None,
    test_client: true,
    patch_notes: false,
    feed_note: false,
    client_installed: true,
    fail: Fail::None,
    starting: None,
    eac_launcher_missing: false,
    standard_playset: false,
    mods: false,
    community: false,
    browsing: false,
    playing_mod: false,
    pointer: None,
    size: (1024., 576.),
};

/// The Playsets page (view 4) and the home's playset line as `workbench_ui` fills them: four
/// store items of a player's playset, or of the standard one.
fn apply_playsets(app: &App, standard: bool, mods: bool, language: Language) {
    let row = |name: &str, kind: &str, title: &str, summary: &str, detail: String| WorkbenchRow {
        name: name.into(),
        kind: kind.into(),
        title: title.into(),
        summary: summary.into(),
        detail: detail.into(),
        ..Default::default()
    };
    let addon = |release: &str, place: usize| {
        let detail = format!("{} · {release}", tr!(language, "Add-on"));
        if standard {
            detail
        } else {
            let loads = tr!(
                language,
                "Loads {place} of {count}",
                place = place,
                count = 2
            );
            format!("{detail} · {loads}")
        }
    };
    // The community patch is the channel's, shown apart from the add-ons as the app does.
    let channel_rows = vec![
        WorkbenchRow {
            installed: true,
            ..row(
                "community_patch",
                "data",
                tr!(language, "Community patch"),
                tr!(
                    language,
                    "Community-maintained bug fixes and multiplayer balance updates."
                ),
                format!("{} · 2026.12.5", tr!(language, "Data pack")),
            )
        },
    ];
    let rows = vec![
        WorkbenchRow {
            installed: !standard,
            later: !standard,
            ..row(
                "control-bar",
                "addon",
                "Control Bar HD",
                "A sharper command bar for wide screens.",
                addon("1.4", 1),
            )
        },
        WorkbenchRow {
            installed: !standard,
            earlier: !standard,
            ..row(
                "shockwave",
                "addon",
                "Shockwave Lite",
                "New units and generals for every faction.",
                addon("2.0", 2),
            )
        },
    ];
    let page = app.global::<Workbench>();
    page.set_rows(ModelRc::new(VecModel::from(rows)));
    page.set_channel_rows(ModelRc::new(VecModel::from(channel_rows)));
    page.set_offers_test(true);
    // A playset of the player's excludes files; the standard one excludes nothing.
    let excludes: Vec<slint::SharedString> = if standard {
        Vec::new()
    } else {
        vec![
            "Data/INI/Object/AmericaVehicle.ini".into(),
            "user:Maps/Old/".into(),
        ]
    };
    page.set_excludes(ModelRc::new(VecModel::from(excludes)));
    // The Maps page shows the map packs apart from the add-ons.
    page.set_map_packs(ModelRc::new(VecModel::from(vec![WorkbenchRow {
        installed: true,
        locked: true,
        ..row(
            "ladder-maps",
            "maps",
            "Ladder maps",
            "The maps of the ranked ladder.",
            format!("{} · 2026.12", tr!(language, "Map pack")),
        )
    }])));
    // A map pack on offer that the playset leaves off, which the Maps page's Browse lists.
    page.set_map_offers(ModelRc::new(VecModel::from(vec![row(
        "tournament-classics",
        "maps",
        "Tournament classics",
        "The maps of past community tournaments.",
        format!("{} · 2026.11", tr!(language, "Map pack")),
    )])));
    // Your mods as `workbench_ui::mod_rows` lists them: on the standard playset all are off.
    let checked = tr!(language, "Not checked by Generals Online");
    let custom = |name: &str, place: Option<usize>, summary: &str| {
        let on = place.filter(|_| !standard);
        WorkbenchRow {
            name: name.into(),
            kind: "custom".into(),
            title: name.into(),
            summary: summary.into(),
            detail: on
                .map(|place| {
                    tr!(
                        language,
                        "Loads {place} of {count}",
                        place = place,
                        count = 3
                    )
                })
                .unwrap_or_default()
                .into(),
            installed: on.is_some(),
            earlier: on.is_some_and(|place| place > 1),
            later: on.is_some_and(|place| place < 3),
            ..Default::default()
        }
    };
    let mine = if mods {
        vec![
            custom("HD Textures Pack.big", Some(2), checked),
            custom("Rise of the Reds", Some(1), checked),
            custom("Shockwave_Voices.big", None, checked),
            custom(
                "old_maps.big",
                Some(3),
                tr!(language, "Missing from your mods folder"),
            ),
        ]
        .into_iter()
        .filter(|row| !standard || row.summary.as_str() == checked)
        .collect()
    } else {
        Vec::new()
    };
    page.set_mods(ModelRc::new(VecModel::from(mine)));
    page.set_mods_folder(true);
    page.set_mods_message(if mods && !standard {
        tr!(
            language,
            "Your mods folder already has {name}, so it was not added.",
            name = "HD Textures Pack.big"
        )
        .into()
    } else {
        slint::SharedString::default()
    });
    app.set_mods_note(if mods && !standard {
        tr!(
            language,
            "Your mods change game data: online games need the same mods."
        )
        .into()
    } else {
        slint::SharedString::default()
    });
}

/// Community mods and the Browse mods view as `workbench_ui` fills them, from fake catalog data
/// (nothing is fetched), with an install of Contra running.
/// Rise of the Reds and Shockwave installed for Zero Hour, Rise of the Reds played with its HUD on
/// and a patch off; or no mods at all.
fn apply_rail_mods(app: &App, playing: bool, language: Language) {
    let page = app.global::<Workbench>();
    let tile = |id: &str, title: &str, badge: &str| RailMod {
        id: id.into(),
        title: title.into(),
        badge: badge.into(),
        game: 0,
    };
    let (tiles, active, addons) = if playing {
        let addon = |name: &str, title: &str, kind: &str, on: bool| WorkbenchRow {
            name: name.into(),
            kind: "catalog".into(),
            title: title.into(),
            detail: format!("{kind} · 2.2").into(),
            installed: on,
            nested: true,
            ..Default::default()
        };
        (
            vec![
                tile("rise-of-the-reds@1-87", "Rise of the Reds", "RR"),
                tile("shockwave@1-201", "Shockwave", "Sh"),
            ],
            ActiveMod {
                id: "rise-of-the-reds@1-87".into(),
                title: "Rise of the Reds".into(),
                version: "1.87".into(),
                moddb: true,
                discord: true,
            },
            vec![
                addon(
                    "rotr-hd-hud@2-2",
                    "ROTR HD HUD",
                    tr!(language, "Add-on"),
                    true,
                ),
                addon("rotr-fixes@1", "ROTR Fixes", tr!(language, "Patch"), false),
            ],
        )
    } else {
        (Vec::new(), ActiveMod::default(), Vec::new())
    };
    page.set_zero_hour_mods(ModelRc::new(VecModel::from(tiles)));
    page.set_generals_mods(ModelRc::default());
    page.set_active_mod(active);
    page.set_mod_addons(ModelRc::new(VecModel::from(addons)));
}

fn apply_catalog(app: &App, community: bool, browsing: bool, view: i32, language: Language) {
    let page = app.global::<Workbench>();
    let installing = community || browsing;
    page.set_addons_browse(browsing);
    app.global::<DeleteAsk>().set_kind(slint::SharedString::default());
    page.set_catalog_message(slint::SharedString::default());
    page.set_progress_text(if installing {
        tr!(
            language,
            "Downloading {name}… {percent}%",
            name = "Contra",
            percent = 45
        )
        .into()
    } else {
        slint::SharedString::default()
    });
    page.set_progress(if installing { 0.45 } else { -1.0 });
    let checked = tr!(language, "Not checked by Generals Online");
    let loads = |place: usize| {
        tr!(
            language,
            "Loads {place} of {count}",
            place = place,
            count = 3
        )
    };
    let row =
        |id: &str, title: &str, detail: String, place: Option<usize>, nested: bool| WorkbenchRow {
            name: id.into(),
            kind: "catalog".into(),
            title: title.into(),
            summary: checked.into(),
            detail: place
                .map_or(detail.clone(), |place| {
                    format!("{detail} · {}", loads(place))
                })
                .into(),
            installed: place.is_some(),
            earlier: place == Some(2),
            later: place == Some(1),
            nested,
            ..Default::default()
        };
    let rows = if community {
        vec![
            row(
                "rise-of-the-reds@1.87",
                "Rise of the Reds",
                format!("{} · 1.87", tr!(language, "Mod")),
                Some(3),
                false,
            ),
            row(
                "rotr-hd-hud@2.1",
                "ROTR HD HUD",
                format!("{} · 2.1", tr!(language, "Add-on")),
                Some(1),
                true,
            ),
            row(
                "zh-fixes@1.04",
                "Zero Hour Fixes",
                format!("{} · 1.04", tr!(language, "Patch")),
                None,
                false,
            ),
            WorkbenchRow {
                kind: "catalog-gone".into(),
                summary: tr!(language, "No longer installed").into(),
                earlier: true,
                later: false,
                ..row(
                    "shockwave@1.2",
                    "shockwave@1.2",
                    String::new(),
                    Some(2),
                    false,
                )
            },
        ]
    } else {
        Vec::new()
    };
    page.set_community(ModelRc::new(VecModel::from(rows)));
    let item = |index: i32, title: &str, kind: &str, version: &str, action: &str| CatalogRow {
        index,
        title: title.into(),
        detail: format!("{kind} · {version}").into(),
        action: action.into(),
        update: version.into(),
        moddb: true,
        ..Default::default()
    };
    let (modk, addon, patch) = (
        tr!(language, "Mod"),
        tr!(language, "Add-on"),
        tr!(language, "Patch"),
    );
    // The rail's + page lists total conversions, a tile's Browse its add-ons and patches.
    let catalog = if !browsing {
        Vec::new()
    } else if view == 5 {
        vec![
            CatalogRow {
                discord: true,
                ..item(0, "Rise of the Reds", modk, "1.87", "installed")
            },
            item(2, "Contra", modk, "009 Final", "install"),
            CatalogRow {
                detail: format!("{modk} · 3.5 · {}", tr!(language, "Deprecated")).into(),
                discord: true,
                ..item(4, "Shockwave", modk, "3.5", "author")
            },
            item(6, "The End of Days", modk, "0.98", "update"),
        ]
    } else {
        vec![
            item(1, "Control Bar HD", addon, "1.4", "installed"),
            item(3, "Shockwave Lite", addon, "2.2", "update"),
            item(5, "Zero Hour Fixes", patch, "1.04", "install"),
            item(7, "HD Ladder Maps", addon, "3", "install"),
        ]
    };
    page.set_catalog(ModelRc::new(VecModel::from(catalog)));
}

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
        operating_system: CheckResult::passed("Microsoft Windows NT 10.0.26200.0"),
        path_compatibility: CheckResult::passed("Compatible path"),
        visual_cpp_runtime: Some(CheckResult::failed(
            "Visual C++ 2015\u{2013}2022 x86 is missing",
        )),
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
    diag.set_repair_enabled(true);

    let content = app.global::<ContentInfo>();
    if shot.options_anticheat >= 0 {
        content.set_anticheat_options(ModelRc::new(VecModel::from(vec![
            slint::SharedString::from("Easy Anti-Cheat"),
            slint::SharedString::from("GenOnline Anti-Cheat"),
        ])));
        content.set_anticheat_index(shot.options_anticheat);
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
    content.set_patch_latest(
        options_text::latest_text(&Latest::Known("v1.0.1".into()), language).into(),
    );
    content.set_patch_link(true);
    content.set_launcher_dir(r"C:\Demo\Launcher".into());
    content.set_zerohour_documents_dir(
        r"C:\Demo\Documents\Command and Conquer Generals Zero Hour Data".into(),
    );
}

/// Fixture Options.ini: custom graphics, a few non-default values (never read from disk).
const FIXTURE_INI: &str = "; screenshot fixture\r\nResolution = 1600 900\r\nStaticGameLOD = Custom\r\nMusicVolume = 40\r\nScrollFactor = 80\r\nMaxParticleCount = 2500\r\nAntiAliasing = 4\r\nUseShadowVolumes = yes\r\nTextureReduction = 1\r\n";

/// Fills the `Prefs` global from a real view-model, like src/gui/prefs_ui.rs does.
fn apply_prefs_fixture(app: &App, shot: &Shot, language: Language) {
    let facts = DisplayFacts {
        native: (1920, 1080),
        refresh_rate: 60,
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
    // Setup: English is the detected Windows language, and the sidebar shows the real version.
    app.set_detected_language(0);
    app.set_launcher_version(env!("CARGO_PKG_VERSION").into());
    app.set_agreement_text(genonline_launcher::launcher::app_state::agreement_text().into());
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
            name: "agreement",
            stage: 8,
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
            name: "game-location-steam",
            stage: 1,
            games: GamesFix::None,
            steam: SteamFix::Offered,
            ..BASE
        },
        Shot {
            name: "game-location-steam-one-missing",
            stage: 1,
            steam: SteamFix::Offered,
            ..BASE
        },
        Shot {
            name: "game-location-steam-de",
            stage: 1,
            language: 1,
            games: GamesFix::None,
            steam: SteamFix::Offered,
            ..BASE
        },
        Shot {
            name: "game-location-steam-download",
            stage: 1,
            games: GamesFix::None,
            steam: SteamFix::Downloading,
            ..BASE
        },
        Shot {
            name: "anticheat",
            stage: 2,
            ..BASE
        },
        Shot {
            name: "anticheat-none",
            stage: 2,
            anticheat: -1,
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
            name: "ready-fix-access",
            stage: 3,
            games: GamesFix::Both,
            ready: ReadyFix::FixAccess,
            ..BASE
        },
        Shot {
            name: "ready-fix-ini",
            stage: 3,
            games: GamesFix::Both,
            ready: ReadyFix::FixIni,
            ..BASE
        },
        Shot {
            name: "ready-fix-both",
            stage: 3,
            games: GamesFix::Both,
            ready: ReadyFix::FixBoth,
            ..BASE
        },
        Shot {
            name: "ready-fix-blocked",
            stage: 3,
            games: GamesFix::Both,
            ready: ReadyFix::FixBlocked,
            ..BASE
        },
        Shot {
            name: "ready-archive-changed",
            stage: 3,
            games: GamesFix::Both,
            ready: ReadyFix::ArchiveChanged,
            ..BASE
        },
        Shot {
            name: "ready-fix-both-de",
            stage: 3,
            language: 1,
            games: GamesFix::Both,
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
            name: "launcher-home",
            stage: 4,
            ..BASE
        },
        Shot {
            name: "launcher-home-de",
            stage: 4,
            language: 1,
            ..BASE
        },
        Shot {
            name: "launcher-home-test",
            stage: 4,
            channel: 1,
            ..BASE
        },
        Shot {
            name: "launcher-home-large",
            stage: 4,
            size: (1152., 720.),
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
            name: "launcher-home-standard",
            stage: 4,
            standard_playset: true,
            ..BASE
        },
        Shot {
            name: "launcher-home-no-test-client",
            stage: 4,
            test_client: false,
            ..BASE
        },
        Shot {
            name: "store",
            stage: 4,
            launcher_view: 5,
            browsing: true,
            ..BASE
        },
        Shot {
            name: "store-de",
            stage: 4,
            launcher_view: 5,
            browsing: true,
            language: 1,
            ..BASE
        },
        Shot {
            name: "launcher-addons-browse",
            stage: 4,
            launcher_view: 6,
            browsing: true,
            ..BASE
        },
        // The cards wrap into more columns in a wider window.
        Shot {
            name: "store-wide",
            stage: 4,
            launcher_view: 5,
            browsing: true,
            size: (1600., 900.),
            ..BASE
        },
        Shot {
            name: "launcher-home-mods",
            stage: 4,
            mods: true,
            ..BASE
        },
        Shot {
            name: "launcher-addons",
            stage: 4,
            launcher_view: 6,
            mods: true,
            community: true,
            ..BASE
        },
        // The Test channel picks its community patch release on the patch row.
        Shot {
            name: "launcher-addons-test",
            stage: 4,
            launcher_view: 6,
            channel: 1,
            ..BASE
        },
        Shot {
            name: "launcher-addons-ar",
            stage: 4,
            launcher_view: 6,
            mods: true,
            community: true,
            language: 3,
            ..BASE
        },
        Shot {
            name: "launcher-home-mod",
            stage: 4,
            playing_mod: true,
            ..BASE
        },
        Shot {
            name: "launcher-home-mod-de",
            stage: 4,
            playing_mod: true,
            language: 1,
            ..BASE
        },
        Shot {
            name: "launcher-home-mods-de",
            stage: 4,
            mods: true,
            language: 1,
            ..BASE
        },
        Shot {
            name: "launcher-home-running",
            stage: 4,
            net: Net::Running,
            ..BASE
        },
        // T25: from the Play click until the game window shows, with the bootstrapper's step.
        Shot {
            name: "launcher-home-starting",
            stage: 4,
            net: Net::Running,
            starting: Some(text::Starting::Loading),
            ..BASE
        },
        Shot {
            name: "launcher-home-starting-slow",
            stage: 4,
            net: Net::Running,
            starting: Some(text::Starting::Slow),
            ..BASE
        },
        // T25: the bootstrapper ended with its own result, not "loaded in-game".
        Shot {
            name: "home-launch-error-anticheat",
            stage: 4,
            fail: Fail::Anticheat,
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
            feed_note: true,
            ..BASE
        },
        Shot {
            name: "home-size-1280",
            stage: 4,
            feed_note: true,
            size: (1280., 720.),
            ..BASE
        },
        Shot {
            name: "home-size-1920",
            stage: 4,
            feed_note: true,
            size: (1920., 1080.),
            ..BASE
        },
        Shot {
            name: "home-size-1920-ar",
            stage: 4,
            feed_note: true,
            size: (1920., 1080.),
            language: 3,
            ..BASE
        },
        Shot {
            name: "size-1920-welcome",
            size: (1920., 1080.),
            ..BASE
        },
        Shot {
            name: "size-1920-options",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            size: (1920., 1080.),
            ..BASE
        },
        Shot {
            name: "size-1920-options-ar",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            size: (1920., 1080.),
            language: 3,
            ..BASE
        },
        Shot {
            name: "size-1920-addons",
            stage: 4,
            launcher_view: 6,
            size: (1920., 1080.),
            ..BASE
        },
        Shot {
            name: "size-1920-addons-browse",
            stage: 4,
            launcher_view: 6,
            browsing: true,
            size: (1920., 1080.),
            ..BASE
        },
        Shot {
            name: "launcher-maps",
            stage: 4,
            launcher_view: 3,
            ..BASE
        },
        Shot {
            name: "launcher-maps-browse",
            stage: 4,
            launcher_view: 3,
            browsing: true,
            ..BASE
        },
        Shot {
            name: "launcher-maps-browse-ar",
            stage: 4,
            launcher_view: 3,
            browsing: true,
            language: 3,
            ..BASE
        },
        // Each page in its other view.
        Shot {
            name: "views-maps-list",
            stage: 4,
            launcher_view: 3,
            flip_views: true,
            ..BASE
        },
        Shot {
            name: "views-replays-list",
            stage: 4,
            launcher_view: 2,
            ..BASE
        },
        Shot {
            name: "views-replays-grid",
            stage: 4,
            launcher_view: 2,
            flip_views: true,
            ..BASE
        },
        Shot {
            name: "views-browse-list",
            stage: 4,
            launcher_view: 6,
            browsing: true,
            flip_views: true,
            ..BASE
        },
        Shot {
            name: "views-store-list",
            stage: 4,
            launcher_view: 5,
            browsing: true,
            flip_views: true,
            ..BASE
        },
        Shot {
            name: "views-store-list-ar",
            stage: 4,
            launcher_view: 5,
            browsing: true,
            flip_views: true,
            language: 3,
            ..BASE
        },
        Shot {
            name: "size-1920-maps",
            stage: 4,
            launcher_view: 3,
            size: (1920., 1080.),
            ..BASE
        },
        Shot {
            name: "home-size-tall",
            stage: 4,
            feed_note: true,
            size: (1024., 900.),
            ..BASE
        },
        Shot {
            name: "home-patch-repair-de",
            stage: 4,
            language: 1,
            patch: PatchFix::Unrecognized,
            feed_note: true,
            ..BASE
        },
        // The sandbox state has an update available, anti-cheat not installed, the Community Patch missing and no test client.
        Shot {
            name: "home-bar-warnings",
            stage: 4,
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
        // A launch failure with an operating system message: the notice wraps it.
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
            size: (1152., 720.),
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
            size: (1152., 720.),
            ..BASE
        },
        Shot {
            name: "launcher-options-large",
            stage: 4,
            launcher_view: 1,
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
            ..BASE
        },
        // The whole page at the design width (1024): where long translations elide.
        Shot {
            name: "options-gameplay-long",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            size: (1024., 1500.),
            ..BASE
        },
        Shot {
            name: "options-display-long",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            size: (1024., 1700.),
            ..BASE
        },
        Shot {
            name: "options-social-long",
            stage: 4,
            launcher_view: 1,
            options_tab: 3,
            size: (1024., 900.),
            ..BASE
        },
        Shot {
            name: "options-gameplay-tall",
            stage: 4,
            launcher_view: 1,
            options_tab: 0,
            size: (1152., 1500.),
            ..BASE
        },
        Shot {
            name: "options-display-tall",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            size: (1152., 1700.),
            ..BASE
        },
        Shot {
            name: "options-display-tall-de",
            stage: 4,
            language: 1,
            launcher_view: 1,
            options_tab: 1,
            size: (1152., 1700.),
            ..BASE
        },
        Shot {
            name: "options-social-tall",
            stage: 4,
            launcher_view: 1,
            options_tab: 3,
            size: (1152., 900.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1152., 720.),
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
            size: (1024., 1500.),
            prefs: PrefFix::DependentsOff,
            ..BASE
        },
        Shot {
            name: "options-dependents-display",
            stage: 4,
            launcher_view: 1,
            options_tab: 1,
            size: (1024., 1700.),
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
            size: (1152., 720.),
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
        {
            let page = app.global::<Workbench>();
            let test = shot.channel == 1;
            let releases: Vec<slint::SharedString> = if test {
                vec![
                    tr!(language, "{release} (recommended)", release = "1.1.0-rc.2").into(),
                    "1.0.4".into(),
                ]
            } else {
                Vec::new()
            };
            page.set_patch_releases(ModelRc::new(VecModel::from(releases)));
            page.set_patch_pick(0);
            page.set_test_channel(test);
        }
        app.set_game(shot.game);
        app.set_games(ModelRc::new(VecModel::from(games_fixture(
            shot.games,
            Language::from_index(shot.language),
        ))));
        app.set_game_menu(if shot.games == GamesFix::Menu { 1 } else { -1 });
        app.set_steam_offered(shot.steam != SteamFix::Off);
        app.set_steam(steam_fixture(
            shot.steam,
            Language::from_index(shot.language),
        ));
        app.set_setup_anticheat(shot.anticheat);
        app.set_setup_eos_p2p(shot.eos_p2p);
        let language = Language::from_index(shot.language);
        let fixture = HomeFixture {
            language,
            net: shot.net,
            rt: shot.rt,
            eac: shot.eac,
            patch: shot.patch,
            fail: shot.fail,
            eac_launcher_missing: shot.eac_launcher_missing,
            test_client: shot.test_client,
            client_installed: shot.client_installed,
            launcher_update: shot.launcher_update,
            patch_notes: shot.patch_notes,
            starting: shot.starting,
        };
        let page = home_fixture::apply_home(&app, &fixture);
        apply_playsets(&app, shot.standard_playset, shot.mods, language);
        apply_catalog(
            &app,
            shot.community,
            shot.browsing,
            shot.launcher_view,
            language,
        );
        apply_rail_mods(&app, shot.playing_mod, language);
        if shot.launcher_view == 3 {
            apply_maps(&app);
            app.global::<Library>().set_maps_browse(shot.browsing);
        }
        if shot.launcher_view == 2 {
            apply_replays(&app);
        }
        // Add a mod is a build feature, shown only on its own page.
        app.global::<Workbench>()
            .set_mods_offered(shot.launcher_view == 5);
        {
            let views = app.global::<Views>();
            views.set_replays_grid(shot.flip_views);
            views.set_maps_grid(!shot.flip_views);
            views.set_catalog_grid(!shot.flip_views);
        }
        if shot.feed_note {
            let notes = patch_notes_feed::parse_notes(SAMPLE_NOTE.as_bytes());
            patch_notes_feed::apply(&app, patch_notes_feed::pick(&notes, &[], None), language);
        }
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
                &genonline_launcher::anticheat::eac::EacError::UacCancelled,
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
        let (message, is_error) = shot.rt.message(language);
        diagnostics.set_runtime_message(message.into());
        diagnostics.set_runtime_message_error(is_error);
        apply_options_fixtures(&app, &shot, language);
        apply_prefs_fixture(&app, &shot, language);
        // One render first builds what the view shows, so a fade-in that starts at `init` (the home
        // after the Playsets page) has run by the snapshot.
        let _ = app.window().take_snapshot()?;
        // Mock time also drives the radar sweep and pings. A 1.13 s step keeps the sweep off its start angle.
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
    use genonline_launcher::text::licenses;
    let about = app.global::<About>();
    about.set_version(env!("CARGO_PKG_VERSION").into());
    about.set_packages(licenses::rust_package_count() as i32);
    let lines: Vec<slint::SharedString> = licenses::Notice::from_index(view)
        .map(|notice| notice.lines().into_iter().map(Into::into).collect())
        .unwrap_or_default();
    about.set_lines(ModelRc::new(VecModel::from(lines)));
    about.set_viewing(view);
}

/// Twelve maps for the Maps grid, each with a flat two-tone preview the size the launcher decodes.
/// Six fake replays, one that needs a download and one for another client version (fixture data).
fn apply_replays(app: &App) {
    let rows: Vec<LibraryRow> = (0..6)
        .map(|i| LibraryRow {
            title: format!("Ladder match {}", i + 1).into(),
            detail: if i % 2 == 0 {
                "Tournament Desert · Alpha, Bravo"
            } else {
                "Twilight Flame · Alpha, Bravo, Charlie, Delta"
            }
            .into(),
            facts: format!(
                "2026-12-0{} 21:14 · {} min{}",
                9 - i,
                12 + i * 3,
                if i == 3 { " · Desync" } else { "" }
            )
            .into(),
            note: match i {
                4 => "Needs 2026.12.2, Community Patch 1.0.1",
                5 => "Other version",
                _ => "Plays here",
            }
            .into(),
            tone: match i {
                4 => "tan",
                5 => "muted",
                _ => "green",
            }
            .into(),
            is_replay: true,
            can_play: i < 5,
            needs_download: i == 4,
            can_delete: true,
            ..Default::default()
        })
        .collect();
    let library = app.global::<Library>();
    library.set_replays_total(rows.len() as i32);
    library.set_replays(ModelRc::new(VecModel::from(rows)));
    library.set_replays_state(2);
}

fn apply_maps(app: &App) {
    use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
    let names = [
        "Alpine Assault",
        "Bitter Winter",
        "Canyon Frost",
        "Dark Mountain",
        "Death Valley",
        "Desert Fury",
        "Dust Devil",
        "Flash Fire",
        "Golden Oasis",
        "Mine",
        "Tournament Desert",
        "Twilight Flame",
    ];
    let rows: Vec<LibraryRow> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(72, 72);
            let (a, b) = ([150 + i as u8 * 6, 130, 90], [70, 90 + i as u8 * 8, 60]);
            for (n, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
                let [r, g, bl] = if (n % 72) + (n / 72) < 80 { a } else { b };
                *pixel = Rgba8Pixel {
                    r,
                    g,
                    b: bl,
                    a: 255,
                };
            }
            let mine = *name == "Mine";
            LibraryRow {
                title: (*name).into(),
                detail: format!("{} players · {} KB", 2 + (i % 4) * 2, 180 + i * 37).into(),
                facts: if mine { "Added 2026-11-28" } else { "" }.into(),
                note: if mine { "Your map" } else { "Official" }.into(),
                tone: "muted".into(),
                preview: Image::from_rgba8(pixels),
                has_preview: true,
                can_delete: mine,
                ..Default::default()
            }
        })
        .collect();
    let library = app.global::<Library>();
    library.set_maps_total(rows.len() as i32);
    library.set_maps(ModelRc::new(VecModel::from(rows)));
    library.set_maps_state(2);
}
