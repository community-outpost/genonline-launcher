//! The states of the launcher home as fixtures: shared by the screenshot example
//! (`examples/capture.rs`) and the layout tests (`tests/slow/home_layout.rs`), both of which include it
//! with `#[path]` and define the compiled `App` in their crate root.

#![allow(dead_code)]

use super::{App, UpdateBanner};
use generals_online_prototype::{
    Language,
    api::BasicStats,
    app_state::{GENERALS_ENABLED, Home},
    eac::EacStatus,
    main_page::{Event, MainPage, Offer, PATCH_NOTES_ENABLED, PatchNotes, RecoveryCheck},
    process::{EAC_EXE, EacLauncherFile, LaunchError},
    selfupdate::{FailureKind, Notice, Version},
    text::{self, HomeFacts},
    updater::Progress,
    vcruntime::{RuntimeAction, RuntimeOutcome, RuntimeReport, RuntimeStatus, RuntimeVersion},
    version::PatchStatus,
};
use slint::ComponentHandle;

/// The launcher home network state of a fixture.
#[derive(Clone, Copy, PartialEq)]
pub enum Net {
    Online,
    Checking,
    Unavailable,
    Running,
}

/// The update state of the launcher home, driven through the real reducer.
#[derive(Clone, Copy, PartialEq)]
pub enum Upd {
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
    /// The launcher applies the update itself (writable game folder, no prompt).
    InstallingHere,
    /// Another update holds the update lock.
    OtherUpdate,
    /// An interrupted update left a journal that cannot be used: "Repair the game".
    Unusable,
}

impl Upd {
    pub fn apply(self, page: &mut MainPage) {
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
            Self::InstallingHere => {
                page.reduce(Event::UpdateRequested);
                page.reduce(Event::UpdateProgress(Progress::Verifying));
                page.reduce(Event::InstallingHere);
            }
            Self::OtherUpdate => {
                page.reduce(Event::Recovery(RecoveryCheck::Busy));
            }
            Self::Unusable => {
                page.reduce(Event::Recovery(RecoveryCheck::Unusable));
            }
            _ => {}
        }
    }
}

/// The Visual C++ runtime of a fixture: the home offer and the Troubleshooting row.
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

    /// Drives the real reducer to the state.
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

/// The anti-cheat row of the Troubleshooting tab.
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

/// Everything the launcher home shows, as the screenshot example and the layout tests set it: the
/// same states, driven through the real reducer and the real `text::home_view`.
#[derive(Clone)]
pub struct HomeFixture {
    pub language: Language,
    pub net: Net,
    pub update: Upd,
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
            update: Upd::UpToDate,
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

    /// What the game folder read gives for this fixture.
    pub fn installation(&self) -> Home {
        Home {
            release: self.client_installed.then(|| "240117".to_owned()),
            client_release: None,
            legacy_release: self.client_installed.then(|| "240117".to_owned()),
            patch: self.patch.status(),
            patch_enabled: true,
            anticheat_provider: "easyanticheat".into(),
            anticheat_available: true,
            anticheat_installed: vec!["easyanticheat"],
            new_client: false,
            eos_p2p: true,
            eos_plugin_installed: false,
            eac_launcher: Some(EacLauncherFile {
                name: EAC_EXE.to_owned(),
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
                release: home.release.as_deref(),
                test_channel: false,
                starting: self.starting,
                stop_armed: false,
                stopped: None,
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

/// Sets the launcher home of `app` (status list, notice, play bar, live pill) and
/// returns the page state it was driven to. The Options pages are the caller's.
pub fn apply_home(app: &App, fixture: &HomeFixture) -> MainPage {
    let language = fixture.language;
    let home = fixture.installation();
    app.set_release_text(text::release_label(home.release.as_deref(), language).into());
    app.set_has_test_client(fixture.test_client);
    let mut page = fixture.net.page();
    drive_launcher_update(&mut page, fixture.launcher_update);
    fixture.update.apply(&mut page);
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
    app.set_patch_notes_enabled(PATCH_NOTES_ENABLED || fixture.patch_notes);
    app.set_patch_notes_available(page.patch_notes.is_some());
    app.set_patch_notes_release(
        page.patch_notes
            .as_ref()
            .map(|notes| notes.release.clone())
            .unwrap_or_default()
            .into(),
    );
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
                update: Upd::Checking,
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
            "update-available",
            HomeFixture {
                update: Upd::Available,
                ..base()
            },
        ),
        (
            "update-downloading",
            HomeFixture {
                update: Upd::Downloading,
                ..base()
            },
        ),
        (
            "update-verifying",
            HomeFixture {
                update: Upd::Verifying,
                ..base()
            },
        ),
        (
            "update-permission",
            HomeFixture {
                update: Upd::Permission,
                ..base()
            },
        ),
        (
            "update-applying",
            HomeFixture {
                update: Upd::Applying,
                ..base()
            },
        ),
        (
            "update-rolled-back",
            HomeFixture {
                update: Upd::RolledBack,
                ..base()
            },
        ),
        (
            "update-download-failed",
            HomeFixture {
                update: Upd::DownloadFailed,
                ..base()
            },
        ),
        (
            "update-recovery",
            HomeFixture {
                update: Upd::Recovery,
                ..base()
            },
        ),
        (
            "update-service-down",
            HomeFixture {
                update: Upd::ServiceDown,
                ..base()
            },
        ),
        (
            "update-installing-here",
            HomeFixture {
                update: Upd::InstallingHere,
                ..base()
            },
        ),
        (
            "update-other-running",
            HomeFixture {
                update: Upd::OtherUpdate,
                ..base()
            },
        ),
        (
            "update-journal-unusable",
            HomeFixture {
                update: Upd::Unusable,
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
            "runtime-update-available",
            HomeFixture {
                rt: Rt::Missing,
                update: Upd::Available,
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
                update: Upd::Available,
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
                update: Upd::Available,
                patch: PatchFix::Missing,
                eac: Eac::NotInstalled,
                ..base()
            },
        ),
        (
            "everything-wrong",
            HomeFixture {
                net: Net::Unavailable,
                update: Upd::RolledBack,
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
