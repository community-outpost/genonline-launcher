use super::fakes::*;
use crate::{launcher::app_state::Stage, text::i18n::Language};
use crate::{
    launcher::{
        app_state::{self, AntiCheat, Game},
        install::*,
    },
    platform::shortcut::Place,
    updater::helper::{Job, JobResult},
};
use std::fs;

/// The one prompt comes before any download, and each job is sent only after its files are verified. The helper stays for the runtime and Easy Anti-Cheat, which run last.
#[test]
fn the_prompt_comes_before_any_download_and_each_job_follows_its_files() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(
        system.calls(),
        [
            Call::Elevate(vec![Job::InstallRuntime, Job::InstallEac]),
            Call::Stage(Job::InstallRuntime),
            Call::Run(Job::InstallRuntime),
            Call::Stage(Job::InstallEac),
            Call::Run(Job::InstallEac),
            Call::Finish,
            Call::End,
        ]
    );
}

#[test]
fn install_without_admin_lines_never_asks() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let session = ready(&fx, AntiCheat::GeneralsOnline, true);
    assert!(!Plan::from_session(&session).unwrap().needs_admin());
    let (outcome, _) = install(&fx, &session, &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert!(system.calls().is_empty());
    let system = FakeSystem::accepting();
    install(&fx, &ready(&fx, AntiCheat::GeneralsOnline, false), &system);
    assert_eq!(system.asked(), [vec![Job::InstallRuntime]]);
}

/// A declined prompt changes nothing, and Try again asks the same single prompt again.
#[test]
fn a_declined_prompt_downloads_and_changes_nothing_and_try_again_asks_again() {
    let fx = fixture();
    let system = FakeSystem::elevating(Elevation::Declined);
    let session = ready(&fx, AntiCheat::Easy, false);
    let (outcome, _) = install(&fx, &session, &system);
    assert_eq!(outcome, Outcome::Declined);
    assert!(written(&fx).is_empty(), "{:?}", written(&fx));
    assert!(system.shortcuts_written().is_empty());
    let (outcome, _) = install(&fx, &session, &system);
    assert_eq!(outcome, Outcome::Declined);
    let both = vec![Job::InstallRuntime, Job::InstallEac];
    assert_eq!(
        system.calls(),
        [Call::Elevate(both.clone()), Call::Elevate(both)]
    );
    assert!(written(&fx).is_empty());
}

/// Only the runtime and Easy Anti-Cheat need the helper: both fail, and the rest of the setup still finishes.
#[test]
fn a_helper_that_cannot_start_fails_only_the_last_lines() {
    let fx = fixture();
    let system = FakeSystem::elevating(Elevation::Failed("no pipe".into()));
    let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(finished.runtime_failed && finished.eac_failed);
    assert!(events.contains(&Event::Line(3, LineState::Failed)));
    assert!(events.contains(&Event::Line(4, LineState::Failed)));
    assert!(events.contains(&Event::Line(0, LineState::Done)));
    assert_eq!(system.calls().len(), 1);
    assert!(fx.paths.ui_state().exists());
}

/// A job whose files cannot be downloaded or verified is never sent, and the others still run.
#[test]
fn a_job_whose_download_fails_is_never_sent() {
    let fx = fixture();
    let system = FakeSystem {
        stage_fails: Some(Job::InstallRuntime),
        ..FakeSystem::accepting()
    };
    let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(finished.runtime_failed && !finished.eac_failed);
    assert!(!system.calls().contains(&Call::Run(Job::InstallRuntime)));
    assert!(system.calls().contains(&Call::Run(Job::InstallEac)));
    assert!(events.contains(&Event::Line(3, LineState::Failed)));
    assert!(events.contains(&Event::Line(4, LineState::Done)));
    assert!(fx.paths.ui_state().exists());
}

/// A broken helper pipe during the last lines fails them, and the saved setup stays.
#[test]
fn a_broken_pipe_fails_the_remaining_last_lines_and_keeps_the_setup() {
    let fx = fixture();
    let system = FakeSystem::answering(|_, _| Err("The pipe is being closed.".into()));
    let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(finished.runtime_failed && finished.eac_failed);
    assert_eq!(
        system.calls(),
        [
            Call::Elevate(vec![Job::InstallRuntime, Job::InstallEac]),
            Call::Stage(Job::InstallRuntime),
            Call::Run(Job::InstallRuntime),
            Call::End,
        ]
    );
    assert!(events.contains(&Event::Line(3, LineState::Failed)));
    assert!(events.contains(&Event::Line(4, LineState::Failed)));
    assert!(fx.paths.ui_state().exists());
}

/// A broken helper pipe during an administrator job the setup needs fails the remaining lines and writes nothing.
#[test]
fn a_broken_pipe_during_the_folder_access_job_writes_nothing() {
    let fx = fixture();
    let system = FakeSystem::answering(|_, _| Err("The pipe is being closed.".into()));
    let session = super::ini_fix::ready_with_fixes(&fx, true, false, false);
    let (outcome, _) = install(&fx, &session, &system);
    assert!(
        matches!(&outcome, Outcome::Failed { line: 0, message } if message == "The pipe is being closed."),
        "{outcome:?}"
    );
    assert!(written(&fx).is_empty());
    assert!(system.shortcuts_written().is_empty());
}

#[test]
fn success_saves_the_setup_and_creates_the_chosen_shortcuts() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let mut session = ready(&fx, AntiCheat::Easy, false);
    session.ready.send_crash_reports = false;
    let (outcome, _) = install(&fx, &session, &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        finished,
        Finished {
            start_game: Game::ZeroHour,
            start_menu_shortcut: true,
            games: vec![Game::Generals, Game::ZeroHour],
            anticheat: Some(AntiCheat::Easy),
            restart_required: false,
            zero_hour: Some(fx.zero_hour.clone()),
            ini_fix_failed: false,
            runtime_failed: false,
            eac_failed: false,
        }
    );
    assert_eq!(
        system.shortcuts_written(),
        [Place::Desktop, Place::StartMenu]
    );
    let launcher: serde_json::Value =
        serde_json::from_slice(&fs::read(fx.paths.launcher_json()).unwrap()).unwrap();
    assert_eq!(launcher["send_crash_reports"], false);
    let state = app_state::load_ui_state(&fx.paths.ui_state())
        .unwrap()
        .unwrap();
    assert_eq!(state.language, Language::German);
    assert_eq!(
        state.generals_folder.as_deref(),
        Some(fx.generals.as_path())
    );
    assert_eq!(
        fx.paths.install_store().get().as_deref(),
        Some(fx.zero_hour.to_string_lossy().as_ref())
    );
}

#[test]
fn switched_off_shortcuts_are_not_created_and_the_lead_follows() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
    session.ready.desktop_shortcut = false;
    session.ready.start_menu_shortcut = false;
    let (outcome, _) = install(&fx, &session, &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(!finished.start_menu_shortcut);
    assert!(system.shortcuts_written().is_empty());
    // An upgrade keeps the old launcher's shortcuts: none are offered or created.
    let system = FakeSystem::accepting();
    let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
    session.upgrade = true;
    install(&fx, &session, &system);
    assert!(system.shortcuts_written().is_empty());
}

#[test]
fn a_generals_only_setup_finishes_on_the_generals_tab() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
    session.zero_hour.skipped = true;
    let (outcome, _) = install(&fx, &session, &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(finished.start_game, Game::Generals);
    assert_eq!(finished.games, [Game::Generals]);
    let state = app_state::load_ui_state(&fx.paths.ui_state())
        .unwrap()
        .unwrap();
    assert_eq!(state.game, Game::Generals);
    assert_eq!(fx.paths.install_store().get(), None);
}

#[test]
fn every_line_reports_its_state_and_the_games_continue_in_the_launcher() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let session = ready(&fx, AntiCheat::Easy, false);
    let plan = Plan::from_session(&session).unwrap();
    let (_, events) = install(&fx, &session, &system);
    let mut tracker = Tracker::new(&plan);
    assert!(tracker.states.iter().all(|s| *s == LineState::Waiting));
    // Launcher, Generals, Zero Hour, runtime, Easy Anti-Cheat: one line after the other.
    let lines: Vec<(usize, LineState)> = events
        .iter()
        .filter_map(|event| match *event {
            Event::Line(index, state) => Some((index, state)),
            _ => None,
        })
        .collect();
    assert_eq!(
        lines,
        [
            (0, LineState::Working),
            (0, LineState::Done),
            (1, LineState::Later),
            (2, LineState::Later),
            (3, LineState::Working),
            (3, LineState::Done),
            (4, LineState::Working),
            (4, LineState::Done),
        ]
    );
    for event in &events {
        tracker.apply(*event);
    }
    assert_eq!(tracker.fraction, 1.0);
    assert_eq!(tracker.current, Some(4));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Fraction(f) if *f > 0.5 && *f < 1.0))
    );
}

/// Cancel tells the helper `done` and stops before the next item.
#[test]
fn cancel_sends_done_and_stops_before_the_next_item() {
    let fx = fixture();
    // Clicked while the helper runs the first folder access job: the second never runs, and nothing is saved.
    let mut session = super::ini_fix::ready_with_fixes(&fx, true, false, false);
    session.fixes.write_access = vec![Game::Generals, Game::ZeroHour];
    let system = FakeSystem::answering(|job, cancel| {
        cancel.cancel();
        Ok(ok(job))
    });
    let (outcome, _) = install(&fx, &session, &system);
    assert_eq!(outcome, Outcome::Cancelled { line: 0 });
    assert_eq!(
        system.calls(),
        [
            Call::Elevate(vec![
                Job::GrantGeneralsFolderAccess,
                Job::GrantZeroHourFolderAccess
            ]),
            Call::Stage(Job::GrantGeneralsFolderAccess),
            Call::Run(Job::GrantGeneralsFolderAccess),
            Call::Finish,
            Call::End,
        ]
    );
    assert!(written(&fx).is_empty());
    assert!(system.shortcuts_written().is_empty());
    // Clicked while the helper runs the runtime: the setup is saved, and Easy Anti-Cheat is skipped and reported.
    let system = FakeSystem::answering(|job, cancel| {
        if job == Job::InstallRuntime {
            cancel.cancel();
        }
        Ok(ok(job))
    });
    let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(finished.eac_failed && !finished.runtime_failed);
    assert_eq!(
        system.calls(),
        [
            Call::Elevate(vec![Job::InstallRuntime, Job::InstallEac]),
            Call::Stage(Job::InstallRuntime),
            Call::Run(Job::InstallRuntime),
            Call::Finish,
            Call::End,
        ]
    );
    assert!(events.contains(&Event::Line(4, LineState::Skipped)));
    assert!(fx.paths.ui_state().exists());
    // Clicked while Easy Anti-Cheat downloads: it is never sent.
    let system = FakeSystem {
        cancel_in_stage: Some(Job::InstallEac),
        ..FakeSystem::accepting()
    };
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
    assert!(
        matches!(&outcome, Outcome::Finished(f) if f.eac_failed),
        "{outcome:?}"
    );
    assert_eq!(
        &system.calls()[3..],
        [Call::Stage(Job::InstallEac), Call::Finish, Call::End]
    );
    // Clicked before anything started: no prompt at all.
    let system = FakeSystem::accepting();
    system.cancel.cancel();
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
    assert_eq!(outcome, Outcome::Cancelled { line: 3 });
    assert!(system.calls().is_empty());
}

/// Easy Anti-Cheat runs after the launcher is saved, so its failure never blocks the rest and Finished says so.
#[test]
fn a_failed_easy_anti_cheat_never_blocks_the_rest_and_finished_says_so() {
    let fx = fixture();
    let system = FakeSystem::answering(|job, _| {
        Ok(if job == Job::InstallEac {
            failed(job)
        } else {
            ok(job)
        })
    });
    let (outcome, events) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(finished.eac_failed && !finished.runtime_failed);
    assert!(events.contains(&Event::Line(0, LineState::Done)));
    assert!(events.contains(&Event::Line(3, LineState::Done)));
    assert!(events.contains(&Event::Line(4, LineState::Failed)));
    assert!(fx.paths.ui_state().exists());
    assert_eq!(
        system.shortcuts_written(),
        [Place::Desktop, Place::StartMenu]
    );
    let done = events
        .iter()
        .position(|e| *e == Event::Line(0, LineState::Done))
        .unwrap();
    let working = events
        .iter()
        .position(|e| *e == Event::Line(4, LineState::Working))
        .unwrap();
    assert!(done < working);
    let notes = crate::text::finished_notes(&finished, Language::English);
    assert_eq!(notes.len(), 1);
    assert!(notes[0].contains("Easy Anti-Cheat"), "{notes:?}");
    // The runtime failing never stops Easy Anti-Cheat (as --apply-jobs).
    let system = FakeSystem::answering(|job, _| {
        Ok(if job == Job::InstallRuntime {
            failed(job)
        } else {
            ok(job)
        })
    });
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, false), &system);
    assert!(matches!(&outcome, Outcome::Finished(f) if f.runtime_failed && !f.eac_failed));
    assert!(system.calls().contains(&Call::Run(Job::InstallEac)));
}

/// A failed folder access job still fails the install, because the INI fix and the setup depend on it.
#[test]
fn a_failed_job_the_setup_needs_names_its_line_and_saves_nothing() {
    let fx = fixture();
    let system = FakeSystem::answering(|job, _| Ok(failed(job)));
    let session = super::ini_fix::ready_with_fixes(&fx, true, false, false);
    let (outcome, events) = install(&fx, &session, &system);
    assert_eq!(
        outcome,
        Outcome::Failed {
            line: 0,
            message: "exit code 1603".into()
        }
    );
    assert!(events.contains(&Event::Line(0, LineState::Failed)));
    assert!(written(&fx).is_empty());
}

/// Each line says what it is doing: the launcher line's writes, then the download with its size, the verification and the installer.
#[test]
fn every_step_reports_what_it_is_doing() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let session = ready(&fx, AntiCheat::Easy, false);
    let (outcome, events) = install(&fx, &session, &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    let details: Vec<Detail> = events
        .iter()
        .filter_map(|event| match event {
            Event::Detail(detail) => Some(*detail),
            _ => None,
        })
        .collect();
    let download = Detail::Downloading {
        received: 512 * 1024,
        total: 1024 * 1024,
        speed: 0,
    };
    assert_eq!(
        details,
        [
            Detail::CopyingLauncher,
            Detail::Registering,
            Detail::SavingSettings,
            Detail::CreatingShortcuts,
            Detail::SavingSettings,
            download,
            Detail::Verifying,
            Detail::RunningInstaller,
            download,
            Detail::Verifying,
            Detail::InstallingService,
        ]
    );
    let mut tracker = Tracker::new(&Plan::from_session(&session).unwrap());
    for event in &events {
        tracker.apply(*event);
    }
    assert_eq!(tracker.detail, None);
}

#[test]
fn a_restart_from_an_installer_reaches_the_finished_screen() {
    let fx = fixture();
    let system = FakeSystem::answering(|job, _| {
        Ok(JobResult {
            restart_required: true,
            ..ok(job)
        })
    });
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(finished.restart_required);
}

/// B1: launcher.json is malformed and both shortcut switches are on.
#[test]
fn a_broken_launcher_json_fails_before_anything_is_written() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.launcher_json().parent().unwrap()).unwrap();
    fs::write(fx.paths.launcher_json(), "{ broken").unwrap();
    let system = FakeSystem::accepting();
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::GeneralsOnline, true), &system);
    assert!(
        matches!(outcome, Outcome::Failed { line: 0, .. }),
        "{outcome:?}"
    );
    assert!(system.shortcuts_written().is_empty());
    assert_eq!(
        fs::read_to_string(fx.paths.launcher_json()).unwrap(),
        "{ broken"
    );
    assert_eq!(fx.paths.install_store().get(), None);
}

/// A step that fails after others wrote puts every file back byte for byte.
#[test]
fn a_failing_shortcut_rolls_back_every_file_it_touched() {
    let fx = fixture();
    let links = tempfile::tempdir().unwrap();
    // A desktop shortcut from before setup.
    fs::write(links.path().join("Desktop.lnk"), b"old link").unwrap();
    let system = FakeSystem::accepting().with_shortcuts(links.path(), Some(Place::StartMenu));
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
    assert_eq!(
        fs::read(links.path().join("Desktop.lnk")).unwrap(),
        b"old link"
    );
    assert!(!links.path().join("StartMenu.lnk").exists());
    assert!(!fx.paths.launcher_json().exists());
    assert_eq!(fx.paths.install_store().get(), None);
    // A new shortcut written before the failure is removed again.
    fs::remove_file(links.path().join("Desktop.lnk")).unwrap();
    install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(!links.path().join("Desktop.lnk").exists());
}

/// B2: both games found, Zero Hour switched off: Zero Hour is never saved or opened.
#[test]
fn a_switched_off_zero_hour_is_never_saved_or_opened() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
    session.zero_hour.skipped = true;
    let (outcome, _) = install(&fx, &session, &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(finished.zero_hour, None);
    session.open_launcher(finished.start_game, finished.zero_hour.as_deref());
    assert_eq!(session.stage, Stage::Launcher);
    assert_eq!(session.game, Game::Generals);
    assert!(session.game_directory.is_empty());
    assert_eq!(fx.paths.install_store().get(), None);
    let reopened = app_state::initial_session_for(&fx.paths, &updater(), Language::English);
    if app_state::GENERALS_ENABLED {
        assert_eq!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.game, Game::Generals);
    } else {
        // Without Generals the Generals-only install is not restored: setup again.
        assert_ne!(reopened.stage, Stage::Launcher);
        assert_eq!(reopened.game, Game::ZeroHour);
    }
    assert!(reopened.game_directory.is_empty());
    let mut session = ready(&fx, AntiCheat::GeneralsOnline, true);
    let (outcome, _) = install(&fx, &session, &FakeSystem::accepting());
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    session.open_launcher(finished.start_game, finished.zero_hour.as_deref());
    assert_eq!(session.game_directory, fx.zero_hour.to_string_lossy());
}
