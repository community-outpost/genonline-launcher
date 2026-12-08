use super::*;
use crate::{
    anticheat::eac::EacStatus,
    launcher::{app_state::Home, main_page::LauncherStage},
    text::{home_status::status_value, test_support::*},
    updater::selfupdate::FailureKind,
};
use std::time::Duration;

/// T25: every home state maps to one button, one line and its tone, and at most one link.
#[test]
fn each_home_state_maps_to_a_button_a_line_and_a_tone() {
    use HomeAction::*;
    let version = crate::updater::selfupdate::Version([1, 0, 14, 0]);
    let launch_error = HomeError::launch(
        &LaunchError::ExecutableMissing("genonline_zerohour_protected.exe".into()),
        Language::English,
    );
    let table: Vec<(&str, Case, Shown)> = vec![
        (
            "ready",
            Case::new(),
            row(
                "Play",
                true,
                Primary,
                "Test · 2026.11.0 rc.1",
                "muted",
                None,
            ),
        ),
        (
            "ready live",
            Case {
                test_channel: false,
                release: Some("240117"),
                ..Case::new()
            },
            row("Play", true, Primary, "Live · 240117", "muted", None),
        ),
        (
            "ready without a release",
            Case {
                release: None,
                ..Case::new()
            },
            row("Play", true, Primary, "Ready to play", "muted", None),
        ),
        (
            "checking network",
            Case::new().page(|p| p.network = Network::Checking),
            row("Play", false, Primary, "Checking network…", "muted", None),
        ),
        (
            "offline",
            Case::new().page(|p| p.network = Network::Unavailable),
            row(
                "Play offline",
                true,
                Primary,
                "Online services unavailable",
                "tan",
                Some(("Retry", RetryNetwork)),
            ),
        ),
        (
            "starting",
            Case {
                starting: Some(Starting::Waiting),
                ..Case::new().page(|p| p.game_running = true)
            },
            row(
                "Starting",
                false,
                Primary,
                "Waiting for the game window",
                "muted",
                None,
            ),
        ),
        (
            "starting, checking anti-cheat",
            Case {
                starting: Some(Starting::Checking),
                ..Case::new().page(|p| p.game_running = true)
            },
            row(
                "Starting",
                false,
                Primary,
                "Checking anti-cheat",
                "muted",
                None,
            ),
        ),
        (
            "starting, loading anti-cheat",
            Case {
                starting: Some(Starting::Loading),
                ..Case::new().page(|p| p.game_running = true)
            },
            row(
                "Starting",
                false,
                Primary,
                "Loading anti-cheat",
                "muted",
                None,
            ),
        ),
        (
            "starting, slow",
            Case {
                starting: Some(Starting::Slow),
                ..Case::new().page(|p| p.game_running = true)
            },
            row("Starting", false, Primary, "Still starting", "muted", None),
        ),
        (
            "running",
            Case::new().page(|p| p.game_running = true),
            row(
                "Stop",
                true,
                Stop,
                "Zero Hour is running · Stop asks first",
                "muted",
                None,
            ),
        ),
        (
            "a client of the other game runs",
            Case {
                other_running: Some("Generals"),
                ..Case::new()
            },
            row(
                "Play",
                true,
                Primary,
                "Test · 2026.11.0 rc.1 · Generals is also running",
                "muted",
                None,
            ),
        ),
        (
            "retail zero hour running",
            Case::new().page(|p| {
                p.game_running = true;
                p.retail = Some(RetailGame::ZeroHour);
            }),
            row(
                "Play",
                false,
                Primary,
                "Retail Zero Hour is running · Close it to play or change settings",
                "muted",
                None,
            ),
        ),
        (
            "retail game of an unknown folder running",
            Case::new().page(|p| {
                p.game_running = true;
                p.retail = Some(RetailGame::Unknown);
            }),
            row(
                "Play",
                false,
                Primary,
                "Retail Generals or Zero Hour is running · Close it to play or change settings",
                "muted",
                None,
            ),
        ),
        (
            "stop asked",
            Case {
                stop_armed: true,
                ..Case::new().page(|p| p.game_running = true)
            },
            row(
                "Stop now",
                true,
                StopNow,
                "Zero Hour closes without saving, an online match is lost",
                "tan",
                Some(("Keep playing", KeepPlaying)),
            ),
        ),
        (
            // A known cause: the button is its fix, and Play would only fail again.
            "launch failed, a file is missing",
            Case {
                error: Some(launch_error.clone()),
                ..Case::new()
            },
            row(
                "Repair",
                true,
                Repair,
                "Launch failed: genonline_zerohour_protected.exe was not found in the game folder.",
                "danger",
                None,
            ),
        ),
        (
            // An unknown cause: Play stays, Repair is the second thing to try.
            "launch failed, the system refused to start it",
            Case {
                error: Some(HomeError::launch(
                    &LaunchError::Spawn(std::io::Error::other("Access is denied. (os error 5)")),
                    Language::English,
                )),
                ..Case::new()
            },
            row(
                "Play",
                true,
                Primary,
                "Launch failed: Failed to launch game: Access is denied. (os error 5)",
                "danger",
                Some(("Repair", Repair)),
            ),
        ),
        (
            // A restart is the fix, and the launcher cannot do it: no Repair.
            "launch failed, Windows must restart",
            Case {
                error: Some(HomeError::launch(
                    &LaunchError::RestartRequired("Easy Anti-Cheat".into()),
                    Language::English,
                )),
                ..Case::new()
            },
            row(
                "Play",
                true,
                Primary,
                "Launch failed: Windows must restart before Easy Anti-Cheat protected play is available. Restart Windows, then reopen Generals Online.",
                "danger",
                None,
            ),
        ),
        (
            "the bootstrapper refused the client",
            Case {
                error: Some(HomeError::anticheat(
                    210,
                    "Unrecognized game client. Cannot continue.",
                )),
                ..Case::new()
            },
            row(
                "Play",
                true,
                Primary,
                "Launch failed: Easy Anti-Cheat 210: Unrecognized game client. Cannot continue.",
                "danger",
                Some(("Repair", Repair)),
            ),
        ),
        (
            "stopped a moment ago",
            Case {
                stopped: Some(Duration::from_secs(1)),
                ..Case::new()
            },
            row("Play", true, Primary, "Zero Hour stopped", "muted", None),
        ),
        (
            "stopped a while ago",
            Case {
                stopped: Some(Duration::from_secs(30)),
                ..Case::new()
            },
            row(
                "Play",
                true,
                Primary,
                "Test · 2026.11.0 rc.1",
                "muted",
                None,
            ),
        ),
        (
            "the game closed while starting",
            Case {
                error: Some(HomeError::closed_while_starting(None, Language::English)),
                ..Case::new()
            },
            row(
                "Play",
                true,
                Primary,
                "Launch failed: The game closed before its window opened",
                "danger",
                Some(("Repair", Repair)),
            ),
        ),
        (
            "channel not saved",
            Case {
                error: Some(HomeError::channel(&"Access denied", Language::English)),
                ..Case::new()
            },
            row(
                "Play",
                true,
                Primary,
                "Could not save the client channel: Access denied",
                "tan",
                None,
            ),
        ),
        // The launcher's own update: past its check it shows only in its banner.
        (
            "launcher check",
            Case::new().page(|p| p.launcher = LauncherUpdate::Checking),
            row(
                "Play",
                false,
                Primary,
                "Checking for updates…",
                "muted",
                None,
            ),
        ),
        (
            "launcher required",
            Case::new().page(|p| p.launcher = LauncherUpdate::Required(version)),
            row(
                "Play",
                false,
                Primary,
                "Test · 2026.11.0 rc.1",
                "muted",
                None,
            ),
        ),
        (
            "launcher downloading",
            Case::new().page(|p| {
                p.launcher = LauncherUpdate::Updating {
                    version,
                    stage: LauncherStage::Downloading {
                        received: 3 * 1024 * 1024,
                        total: 6 * 1024 * 1024,
                    },
                }
            }),
            row(
                "Play",
                false,
                Primary,
                "Test · 2026.11.0 rc.1",
                "muted",
                None,
            ),
        ),
        (
            "launcher restarting",
            Case::new().page(|p| {
                p.launcher = LauncherUpdate::Updating {
                    version,
                    stage: LauncherStage::Restarting { seconds: 5 },
                }
            }),
            row(
                "Play",
                false,
                Primary,
                "Test · 2026.11.0 rc.1",
                "muted",
                None,
            ),
        ),
        (
            "launcher failed",
            Case::new().page(|p| {
                p.launcher = LauncherUpdate::Failed {
                    version,
                    reason: FailureKind::Signature,
                }
            }),
            row(
                "Play",
                true,
                Primary,
                "Test · 2026.11.0 rc.1",
                "muted",
                None,
            ),
        ),
        (
            "runtime missing",
            Case::new().page(|p| {
                p.runtime = RuntimeState::Needed {
                    outdated: false,
                    failure: None,
                }
            }),
            row(
                "Install game runtime",
                true,
                Primary,
                "Zero Hour needs the Microsoft Visual C++ runtime",
                "tan",
                Some(("Play anyway", Secondary)),
            ),
        ),
        (
            "runtime failed",
            Case::new().page(|p| {
                p.runtime = RuntimeState::Needed {
                    outdated: false,
                    failure: Some("Runtime setup failed (exit code 1603)".into()),
                }
            }),
            row(
                "Install game runtime",
                true,
                Primary,
                "The game runtime could not be installed: Runtime setup failed (exit code 1603)",
                "danger",
                Some(("Play anyway", Secondary)),
            ),
        ),
        (
            "runtime downloading",
            Case::new().page(|p| {
                p.runtime = RuntimeState::Installing {
                    stage: RuntimeStage::Downloading {
                        received: 3 * 1024 * 1024,
                        total: 6 * 1024 * 1024,
                    },
                    action: crate::platform::vcruntime::RuntimeAction::Install,
                    outdated: false,
                }
            }),
            row(
                "Downloading · 50%",
                false,
                Primary,
                "3.0 of 6.0 MB",
                "muted",
                Some(("Cancel", Secondary)),
            ),
        ),
        (
            "anti-cheat not installed",
            Case {
                service: Some(EacStatus::NotInstalled),
                ..Case::new()
            },
            row(
                "Install",
                true,
                InstallAnticheat,
                "Anti-cheat · needs administrator",
                "tan",
                Some(("Play anyway", Play)),
            ),
        ),
        (
            "anti-cheat launcher missing",
            Case::new().home(|h| h.eac_launcher.as_mut().unwrap().present = false),
            row(
                "Repair",
                true,
                Repair,
                "genonline_zerohour_protected.exe was not found in the game folder.",
                "danger",
                None,
            ),
        ),
        (
            "anti-cheat files missing",
            Case::new().home(|h| h.anticheat_available = false),
            row(
                "Repair",
                true,
                Repair,
                "Anti-cheat files missing",
                "tan",
                Some(("Play anyway", Play)),
            ),
        ),
        (
            "anti-cheat restart",
            Case {
                service: Some(EacStatus::RestartRequired {
                    component: "Easy Anti-Cheat".into(),
                }),
                ..Case::new()
            },
            row(
                "Play",
                true,
                Primary,
                "Restart Windows to finish Easy Anti-Cheat setup. EAC-protected play is unavailable until then.",
                "tan",
                None,
            ),
        ),
        (
            "anti-cheat setup running",
            Case {
                service: Some(EacStatus::NotInstalled),
                eac_busy: true,
                ..Case::new()
            },
            row(
                "Installing…",
                false,
                Primary,
                "Installing Easy Anti-Cheat…",
                "muted",
                None,
            ),
        ),
        (
            "anti-cheat setup failed",
            Case {
                service: Some(EacStatus::NotInstalled),
                eac_error: Some("The setup was refused"),
                ..Case::new()
            },
            row(
                "Install",
                true,
                InstallAnticheat,
                "Easy Anti-Cheat could not be installed: The setup was refused",
                "danger",
                None,
            ),
        ),
        (
            "anti-cheat ready again after a failure",
            Case {
                eac_error: Some("The setup was refused"),
                ..Case::new()
            },
            row(
                "Play",
                true,
                Primary,
                "Test · 2026.11.0 rc.1",
                "muted",
                None,
            ),
        ),
        // Offline play needs neither the launcher nor the service.
        (
            "offline without the anti-cheat",
            Case {
                service: Some(EacStatus::NotInstalled),
                ..Case::new()
                    .page(|p| p.network = Network::Unavailable)
                    .home(|h| h.eac_launcher.as_mut().unwrap().present = false)
            },
            row(
                "Play offline",
                true,
                Primary,
                "Online services unavailable",
                "tan",
                Some(("Retry", RetryNetwork)),
            ),
        ),
        (
            "patch missing",
            Case::new().home(|h| h.patch = PatchStatus::Missing),
            row(
                "Repair",
                true,
                Repair,
                "Community Patch needs repair",
                "tan",
                Some(("Play anyway", Play)),
            ),
        ),
        (
            "patch unrecognized",
            Case::new().home(|h| h.patch = PatchStatus::Unrecognized),
            row(
                "Repair",
                true,
                Repair,
                "The Community Patch file is not a published release",
                "tan",
                Some(("Play anyway", Play)),
            ),
        ),
    ];
    let mut failures = Vec::new();
    for (name, case, expected) in &table {
        let actual = shown(&case.view(Language::English));
        if actual != *expected {
            failures.push(format!("{name}:\n  got  {actual:?}\n  want {expected:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_button_carries_the_progress_the_spinner_and_the_stop_style() {
    let case = Case::new().page(|p| {
        p.runtime = RuntimeState::Installing {
            stage: RuntimeStage::Downloading {
                received: 50,
                total: 100,
            },
            action: crate::platform::vcruntime::RuntimeAction::Install,
            outdated: false,
        }
    });
    let view = case.view(Language::English);
    assert_eq!(
        (view.progress, view.spinner, view.style),
        (Some(0.5), false, "go")
    );
    // The play triangle is on Play only, never on a fix.
    assert_eq!(Case::new().view(Language::English).style, "play");
    let fix = Case::new()
        .home(|h| h.patch = PatchStatus::Missing)
        .view(Language::English);
    assert_eq!(fix.style, "go");
    let starting = Case {
        starting: Some(Starting::Waiting),
        ..Case::new().page(|p| p.game_running = true)
    }
    .view(Language::English);
    assert!(starting.spinner && starting.progress.is_none());
    let running = Case::new()
        .page(|p| p.game_running = true)
        .view(Language::English);
    assert_eq!((running.style, running.spinner), ("stop", false));
    let asked = Case {
        stop_armed: true,
        ..Case::new().page(|p| p.game_running = true)
    }
    .view(Language::English);
    assert_eq!(asked.style, "danger");
    // Only the plain Ready state lets an optional step (a new client's update) take the button.
    assert!(Case::new().view(Language::English).ready);
    assert!(
        !Case::new()
            .home(|h| h.patch = PatchStatus::Missing)
            .view(Language::English)
            .ready
    );
    let de = Case::new()
        .page(|p| p.game_running = true)
        .view(Language::German);
    assert_ne!(de.primary, "Stop");
}

#[test]
fn the_client_views_turn_the_button_into_install_or_update() {
    let base = view_of(&online_page());
    let english = Language::English;
    let install = installable_view(base.clone(), "Generals", None, false, english);
    assert_eq!(
        shown(&install),
        row(
            "Install",
            true,
            HomeAction::Primary,
            "Generals Online for Generals is not installed yet.",
            "tan",
            None
        )
    );
    let failed = installable_view(base.clone(), "Generals", Some("HTTP 404"), false, english);
    assert_eq!(
        (failed.line.as_str(), failed.tone, failed.primary_enabled),
        ("Install failed: HTTP 404", "danger", true)
    );
    // S9: a running game holds Install off with the reason, and the last failure waits.
    let held = installable_view(base.clone(), "Generals", Some("HTTP 404"), true, english);
    assert_eq!(
        (held.line.as_str(), held.tone, held.primary_enabled),
        ("Close the game to install.", "tan", false)
    );
    let running = installing_view(
        base.clone(),
        3 * 1024 * 1024,
        6 * 1024 * 1024,
        false,
        english,
    );
    assert_eq!(
        shown(&running),
        row(
            "Installing…",
            false,
            HomeAction::Primary,
            "3.0 of 6.0 MB",
            "muted",
            Some(("Cancel", HomeAction::Secondary))
        )
    );
    assert_eq!(running.progress, Some(0.5));
    let update = client_update_view(base.clone(), "2026.11.1", None, english);
    assert_eq!(
        shown(&update),
        row(
            "Update",
            true,
            HomeAction::UpdateClient,
            "Release 2026.11.1 is ready to install.",
            "tan",
            Some(("Play anyway", HomeAction::Play))
        )
    );
    let update_failed = client_update_view(base.clone(), "2026.11.1", Some("HTTP 404"), english);
    assert_eq!(
        (update_failed.line.as_str(), update_failed.tone),
        ("Update failed: HTTP 404", "danger")
    );
    let repair_failed = installed_client_view(base.clone(), None, Some("HTTP 404"), false, english);
    assert_eq!(
        shown(&repair_failed),
        row(
            &base.primary,
            base.primary_enabled,
            base.action,
            "Install failed: HTTP 404",
            "danger",
            Some(("Repair", HomeAction::Repair))
        )
    );
    assert_eq!(
        shown(&installed_client_view(
            base.clone(),
            None,
            None,
            false,
            english
        )),
        shown(&base)
    );
    let unchecked = installed_client_view(base.clone(), None, None, true, english);
    assert_eq!(
        shown(&unchecked),
        row(
            &base.primary,
            base.primary_enabled,
            base.action,
            "Could not check for updates",
            "muted",
            None
        )
    );
    let newer = newer_launcher_view(base.clone(), english);
    assert_eq!(
        shown(&newer),
        row(
            "Play offline",
            base.primary_enabled,
            HomeAction::Primary,
            "A newer launcher is needed",
            "danger",
            None
        )
    );
    assert!(!newer.ready);
    assert_eq!(newer.style, "play");
    let waiting = checking_before_play_view(base.clone(), english);
    assert_eq!(
        shown(&waiting),
        row(
            "Checking…",
            false,
            HomeAction::Primary,
            "Checking for updates…",
            "muted",
            None
        )
    );
    assert!(waiting.spinner);
    assert_eq!(
        shown(&installed_client_view(
            base.clone(),
            Some("2026.11.1"),
            None,
            false,
            english
        )),
        shown(&update)
    );
    let missing = not_installed_view(base.clone(), "Generals", english);
    assert_eq!(
        (
            missing.primary.as_str(),
            missing.primary_enabled,
            missing.tone
        ),
        ("Not installed", false, "tan")
    );
    let locate = locate_generals_view(base.clone(), english);
    assert_eq!(
        (
            locate.primary.as_str(),
            locate.primary_enabled,
            locate.action,
            locate.tone
        ),
        ("Locate Generals", true, HomeAction::Primary, "tan")
    );
    assert_eq!(
        locate.line,
        "Generals Online for Generals needs the Command & Conquer Generals base game, and its folder is not set."
    );
    let unavailable = not_available_view(base, "Generals", true, english);
    assert_eq!(
        unavailable.line,
        "Generals Online for Generals has no release on this channel. It is available on the Test channel."
    );
    assert!(!unavailable.primary_enabled && unavailable.link.is_none());
}

#[test]
fn the_status_list_is_pending_until_the_folder_is_read() {
    let view = home_view(&online_page(), &HomeFacts::default(), Language::English);
    assert_eq!(view.anticheat, status_value("Checking…", false));
    assert_eq!(view.patch, status_value("Checking…", false));
    assert_eq!(view.runtime, status_value("Installed", false));
}

/// Every combination of the inputs in every language gives one button, one non-empty line and a known tone.
#[test]
fn every_home_state_has_one_line_and_a_known_tone() {
    let runtimes = [
        RuntimeState::Unknown,
        RuntimeState::Ready,
        RuntimeState::Needed {
            outdated: true,
            failure: Some("Runtime setup failed (exit code 1603)".into()),
        },
        RuntimeState::Installing {
            stage: RuntimeStage::Downloading {
                received: 1,
                total: 2,
            },
            action: crate::platform::vcruntime::RuntimeAction::Install,
            outdated: false,
        },
    ];
    let mut homes = vec![None, Some(healthy_home())];
    for mutate in [
        (|h: &mut Home| h.eac_launcher.as_mut().unwrap().present = false) as fn(&mut Home),
        |h| h.anticheat_available = false,
        |h| h.patch = PatchStatus::Unrecognized,
    ] {
        let mut home = healthy_home();
        mutate(&mut home);
        homes.push(Some(home));
    }
    let services = [
        None,
        Some(EacStatus::Installed),
        Some(EacStatus::NotInstalled),
        Some(EacStatus::RestartRequired {
            component: "Easy Anti-Cheat".into(),
        }),
    ];
    let errors = [
        None,
        Some(HomeError::anticheat(
            210,
            "Failed to execute the game process.",
        )),
        Some(HomeError::channel(&"denied", Language::English)),
    ];
    let mut combinations = 0;
    for language in Language::ALL {
        for network in [Network::Checking, Network::Online, Network::Unavailable] {
            for (game_running, starting) in
                [(false, None), (true, None), (true, Some(Starting::Slow))]
            {
                {
                    for runtime in &runtimes {
                        for home in &homes {
                            for service in &services {
                                for error in &errors {
                                    let case = Case {
                                        page: MainPage {
                                            network,
                                            game_running,
                                            runtime: runtime.clone(),
                                            ..MainPage::default()
                                        },
                                        home: home.clone(),
                                        service: service.clone(),
                                        error: error.clone(),
                                        starting,
                                        ..Case::new()
                                    };
                                    let view = case.view(language);
                                    combinations += 1;
                                    let at = || {
                                        format!(
                                            "{language:?} {network:?} running={game_running} {starting:?} {runtime:?} {home:?} {service:?} {error:?}"
                                        )
                                    };
                                    assert!(!view.primary.is_empty(), "{}", at());
                                    assert!(!view.line.is_empty(), "{}", at());
                                    assert!(
                                        ["muted", "tan", "danger"].contains(&view.tone),
                                        "{}",
                                        at()
                                    );
                                    if let Some(link) = &view.link {
                                        assert!(!link.label.is_empty(), "{}", at());
                                    }
                                    if starting.is_some() {
                                        assert!(
                                            view.spinner
                                                && !view.primary_enabled
                                                && view.link.is_none(),
                                            "{}",
                                            at()
                                        );
                                    }
                                    if game_running {
                                        assert_ne!(view.tone, "danger", "{}", at());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(combinations > 5_000, "{combinations}");
}

#[test]
fn an_update_started_by_play_says_update_and_play_while_it_runs() {
    let base = Case::new().view(Language::English);
    let label =
        |then_play, language| installing_view(base.clone(), 0, 0, then_play, language).primary;
    assert_eq!(label(false, Language::English), "Installing…");
    assert_eq!(label(true, Language::English), "Update & play");
    assert_eq!(label(true, Language::German), "Aktualisieren & spielen");
}
