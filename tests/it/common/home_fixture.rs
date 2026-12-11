//! The launcher home states as fixtures, shared by `examples/capture.rs` and `tests/slow/home_layout.rs`.
//! Both include this file with `#[path]` and define the compiled `App` in their crate root.

#![allow(dead_code)]

use super::{App, UpdateBanner};
use genonline_launcher::{
    Language,
    anticheat::eac::EacStatus,
    game::{
        detect::Game,
        launch::{EacLauncherFile, LaunchError},
        version::PatchStatus,
    },
    launcher::{
        app_state::{GENERALS_ENABLED, Home},
        main_page::{Event, MainPage},
    },
    online::api::BasicStats,
    platform::vcruntime::{
        RuntimeAction, RuntimeOutcome, RuntimeReport, RuntimeStatus, RuntimeVersion,
    },
    text::{self, HomeFacts},
    updater::{
        Progress,
        selfupdate::{FailureKind, Notice, Version},
    },
};
use slint::ComponentHandle;

#[derive(Clone, Copy, PartialEq)]
pub enum Net {
    Online,
    Checking,
    Unavailable,
    Running,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Rt {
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
    pub fn status(self) -> RuntimeStatus {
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

    pub fn apply(self, page: &mut MainPage, language: Language) {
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
    pub fn message(self, language: Language) -> (String, bool) {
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

/// The failure the home reports on the line under the button.
#[derive(Clone, Copy, PartialEq)]
pub enum Fail {
    None,
    /// The Easy Anti-Cheat bootstrapper refused the client (its log).
    Anticheat,
    /// The launch failed with an operating system message of a few lines.
    Launch,
    /// A launch failure long enough to scroll the notice area.
    LaunchLong,
    /// The client channel could not be saved.
    Channel,
}

impl Fail {
    pub fn error(self, language: Language) -> Option<text::HomeError> {
        let spawn = |detail: &str| LaunchError::Spawn(std::io::Error::other(detail.to_owned()));
        match self {
            Self::None => None,
            Self::Anticheat => Some(text::HomeError::anticheat(
                210,
                "Unrecognized game client. Cannot continue.",
            )),
            Self::Launch => Some(text::HomeError::launch(
                &spawn(
                    "The requested operation requires elevation. (os error 740) while starting C:\\Demo\\Zero Hour (screenshot fixture)\\GeneralsOnlineZH_60.exe",
                ),
                language,
            )),
            Self::LaunchLong => Some(text::HomeError::launch(
                &spawn(&"The requested operation requires elevation. (os error 740) while starting C:\\Demo\\Zero Hour (screenshot fixture)\\GeneralsOnlineZH_60.exe. ".repeat(3)),
                language,
            )),
            Self::Channel => Some(text::HomeError::channel(
                &"Access is denied. (os error 5)",
                language,
            )),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Eac {
    Installed,
    NotInstalled,
    Restart,
    Busy,
    Failed,
}

/// The Community Patch status of a fixture (status-list row and Content & plugins plate).
#[derive(Clone, Copy, PartialEq)]
pub enum PatchFix {
    Recognized,
    /// Missing: repair recommended.
    Missing,
    /// Present but not a published release: repair recommended.
    Unrecognized,
}

impl PatchFix {
    pub fn status(self) -> PatchStatus {
        match self {
            Self::Recognized => PatchStatus::Recognized("1.0.1".into()),
            Self::Missing => PatchStatus::Missing,
            Self::Unrecognized => PatchStatus::Unrecognized,
        }
    }
}

impl Net {
    /// Drives the real state machine to the state, so fixtures show what the app shows.
    pub fn page(self) -> MainPage {
        let mut page = MainPage::default();
        page.reduce(Event::Entered {
            game_running: self == Self::Running,
        });
        // The launcher's own release check answers first in the app: this launcher is current.
        page.reduce(Event::LauncherChecked(None));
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

/// The fixture sets everything the launcher home shows, through the real reducer and `text::home_view`.
#[derive(Clone)]
pub struct HomeFixture {
    pub language: Language,
    pub net: Net,
    pub rt: Rt,
    pub eac: Eac,
    pub patch: PatchFix,
    pub fail: Fail,
    /// The Easy Anti-Cheat launcher file is not in the game folder.
    pub eac_launcher_missing: bool,
    /// A test client is installed (the version picker has a menu and a chevron).
    pub test_client: bool,
    /// The online client is installed (its release shows in the version picker).
    pub client_installed: bool,
    /// The launcher update, driven through the real reducer (`Notice::None`: the launcher is current).
    pub launcher_update: Notice,
    /// The patch notes feature switch forced on.
    pub patch_notes: bool,
    /// The game was started and its window is not visible yet (with `Net::Running`).
    pub starting: Option<text::Starting>,
}

impl HomeFixture {
    pub const fn new() -> Self {
        Self {
            language: Language::English,
            net: Net::Online,
            rt: Rt::Present,
            eac: Eac::Installed,
            patch: PatchFix::Recognized,
            fail: Fail::None,
            eac_launcher_missing: false,
            test_client: true,
            client_installed: true,
            launcher_update: Notice::None,
            patch_notes: false,
            starting: None,
        }
    }

    /// The anti-cheat service state the Troubleshooting fixture implies.
    pub fn eac_status(&self) -> EacStatus {
        match self.eac {
            Eac::Installed | Eac::Busy => EacStatus::Installed,
            Eac::NotInstalled | Eac::Failed => EacStatus::NotInstalled,
            Eac::Restart => EacStatus::RestartRequired {
                component: "Easy Anti-Cheat".into(),
            },
        }
    }

    pub fn installation(&self) -> Home {
        Home {
            client_release: self.client_installed.then(|| "240117".to_owned()),
            channel_release: None,
            patch: self.patch.status(),
            patch_enabled: true,
            patch_pack_repair: false,
            anticheat_provider: "easyanticheat".into(),
            anticheat_available: true,
            anticheat_choice: "easyanticheat",
            anticheat_installed: vec!["easyanticheat"],
            new_client: false,
            eos_p2p: true,
            eos_plugin_installed: false,
            eac_launcher: Some(EacLauncherFile {
                name: Game::ZeroHour.protected_exe(),
                present: !self.eac_launcher_missing,
            }),
        }
    }
}

impl Default for HomeFixture {
    fn default() -> Self {
        Self::new()
    }
}

impl HomeFixture {
    /// The home view of the page state, as `main.rs` builds it.
    pub fn view(&self, page: &MainPage) -> text::HomeView {
        let (home, eac_status) = (self.installation(), self.eac_status());
        let error = self.fail.error(self.language);
        text::home_view(
            page,
            &HomeFacts {
                installation: Some(&home),
                eac_service: Some(&eac_status),
                eac_busy: matches!(self.eac, Eac::Busy),
                eac_error: None,
                error: error.as_ref(),
                game: "Zero Hour",
                release: home.client_release.as_deref(),
                test_channel: false,
                starting: self.starting,
                stop_armed: false,
                stopped: None,
                other_running: None,
            },
            self.language,
        )
    }
}

/// The launcher release check found `notice`'s version and the update went as far as `notice`.
fn drive_launcher_update(page: &mut MainPage, notice: Notice) {
    let Some(version) = notice.version() else {
        return;
    };
    page.reduce(Event::LauncherChecked(Some(version)));
    match notice {
        Notice::Downloading { percent, .. } => {
            page.reduce(Event::LauncherProgress(Progress::Downloading {
                received: u64::from(percent) * 1024 * 1024,
                total: 100 * 1024 * 1024,
            }));
        }
        Notice::Verifying(_) => {
            page.reduce(Event::LauncherProgress(Progress::Verifying));
        }
        Notice::Starting(_) => {
            page.reduce(Event::LauncherProgress(Progress::Verifying));
            page.reduce(Event::LauncherRestarting);
        }
        Notice::Failed(_) => {
            page.reduce(Event::LauncherUpdateFailed {
                reason: FailureKind::Signature,
            });
        }
        Notice::None | Notice::Available(_) => {}
    }
}

/// Sets the launcher update banner of `app` for `page`, as `main.rs` does.
pub fn apply_banner(app: &App, page: &MainPage, language: Language) {
    let banner = text::launcher_banner(page, language).unwrap_or_default();
    let b = app.global::<UpdateBanner>();
    b.set_text(banner.text.into());
    b.set_tone(banner.tone.into());
    b.set_progress(banner.progress.unwrap_or(-1.0));
    b.set_action(banner.action.into());
    b.set_action_enabled(banner.action_enabled);
}

/// Sets the launcher home of `app` and returns the page state it was driven to, while the Options pages are left to the caller.
pub fn apply_home(app: &App, fixture: &HomeFixture) -> MainPage {
    let language = fixture.language;
    let home = fixture.installation();
    app.set_release_text(text::release_label(home.client_release.as_deref(), language).into());
    app.set_has_test_client(fixture.test_client);
    let mut page = fixture.net.page();
    drive_launcher_update(&mut page, fixture.launcher_update);
    fixture.rt.apply(&mut page, language);
    let view = fixture.view(&page);
    app.set_anticheat_value(view.anticheat.value.into());
    app.set_anticheat_warn(view.anticheat.warn);
    app.set_patch_value(view.patch.value.into());
    app.set_patch_warn(view.patch.warn);
    app.set_runtime_value(view.runtime.value.into());
    app.set_runtime_warn(view.runtime.warn);
    app.set_progress(view.progress.unwrap_or(-1.0));
    app.set_play_text(view.primary.into());
    app.set_can_play(view.primary_enabled);
    app.set_play_style(view.style.into());
    app.set_play_spinner(view.spinner);
    app.set_status_line(view.line.into());
    app.set_status_tone(view.tone.into());
    let link = view.link;
    app.set_status_link_text(
        link.as_ref()
            .map(|link| link.label.clone())
            .unwrap_or_default()
            .into(),
    );
    app.set_status_link_enabled(link.is_some_and(|link| link.enabled));
    apply_banner(app, &page, language);

    app.set_game_running(page.game_running);
    app.set_options_enabled(page.options_enabled());
    app.set_generals_offered(GENERALS_ENABLED);
    app.set_patch_notes_enabled(fixture.patch_notes);
    app.set_patch_notes_available(fixture.patch_notes);
    app.set_patch_notes_release("240117".into());
    let stats = page.stats.unwrap_or_default();
    app.set_home_state(match fixture.net {
        Net::Online => 0,
        Net::Checking => 1,
        Net::Unavailable => 2,
        Net::Running => 3,
    });
    app.set_home_note(text::home_note(page.view(), language).into());
    app.set_has_stats(page.stats.is_some());
    app.set_lobbies(stats.lobbies);
    app.set_lobbies_text(text::format_count(stats.lobbies, language).into());
    app.set_players_text(text::format_count(stats.players, language).into());
    page
}

/// Every state the home can be in, named: the layout tests render each in every language.
pub fn home_states() -> Vec<(&'static str, HomeFixture)> {
    let base = HomeFixture::new;
    vec![
        ("ready", base()),
        (
            "ready-no-test-client",
            HomeFixture {
                test_client: false,
                client_installed: false,
                ..base()
            },
        ),
        (
            "checking-network",
            HomeFixture {
                net: Net::Checking,
                ..base()
            },
        ),
        (
            "offline",
            HomeFixture {
                net: Net::Unavailable,
                ..base()
            },
        ),
        (
            "running",
            HomeFixture {
                net: Net::Running,
                ..base()
            },
        ),
        (
            "runtime-missing",
            HomeFixture {
                rt: Rt::Missing,
                ..base()
            },
        ),
        (
            "runtime-outdated",
            HomeFixture {
                rt: Rt::Outdated,
                ..base()
            },
        ),
        (
            "runtime-failed",
            HomeFixture {
                rt: Rt::MissingFailed,
                ..base()
            },
        ),
        (
            "runtime-downloading",
            HomeFixture {
                rt: Rt::Downloading,
                ..base()
            },
        ),
        (
            "runtime-permission",
            HomeFixture {
                rt: Rt::Permission,
                ..base()
            },
        ),
        (
            "runtime-applying",
            HomeFixture {
                rt: Rt::Applying,
                ..base()
            },
        ),
        (
            "patch-missing",
            HomeFixture {
                patch: PatchFix::Missing,
                ..base()
            },
        ),
        (
            "patch-unrecognized",
            HomeFixture {
                patch: PatchFix::Unrecognized,
                ..base()
            },
        ),
        (
            "eac-not-installed",
            HomeFixture {
                eac: Eac::NotInstalled,
                ..base()
            },
        ),
        (
            "eac-restart",
            HomeFixture {
                eac: Eac::Restart,
                ..base()
            },
        ),
        (
            "eac-launcher-missing",
            HomeFixture {
                eac_launcher_missing: true,
                ..base()
            },
        ),
        (
            "launch-error",
            HomeFixture {
                fail: Fail::Launch,
                ..base()
            },
        ),
        (
            "launch-error-long",
            HomeFixture {
                fail: Fail::LaunchLong,
                ..base()
            },
        ),
        (
            "channel-error",
            HomeFixture {
                fail: Fail::Channel,
                ..base()
            },
        ),
        (
            "warnings",
            HomeFixture {
                patch: PatchFix::Missing,
                eac: Eac::NotInstalled,
                test_client: false,
                client_installed: false,
                ..base()
            },
        ),
        (
            "launcher-update",
            HomeFixture {
                launcher_update: Notice::Available(NEXT_LAUNCHER),
                ..base()
            },
        ),
        (
            "launcher-update-downloading",
            HomeFixture {
                launcher_update: Notice::Downloading {
                    version: NEXT_LAUNCHER,
                    percent: 42,
                },
                ..base()
            },
        ),
        (
            "launcher-update-restarting",
            HomeFixture {
                launcher_update: Notice::Starting(NEXT_LAUNCHER),
                ..base()
            },
        ),
        (
            "launcher-update-failed",
            HomeFixture {
                launcher_update: Notice::Failed(NEXT_LAUNCHER),
                ..base()
            },
        ),
        (
            "patch-notes",
            HomeFixture {
                patch_notes: true,
                patch: PatchFix::Missing,
                eac: Eac::NotInstalled,
                ..base()
            },
        ),
        (
            "everything-wrong",
            HomeFixture {
                net: Net::Unavailable,
                rt: Rt::MissingFailed,
                patch: PatchFix::Unrecognized,
                eac: Eac::Restart,
                fail: Fail::LaunchLong,
                eac_launcher_missing: true,
                launcher_update: Notice::Available(NEXT_LAUNCHER),
                patch_notes: true,
                ..base()
            },
        ),
    ]
}

pub const NEXT_LAUNCHER: Version = Version([1, 0, 14, 0]);
