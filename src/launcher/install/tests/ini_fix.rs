use super::fakes::*;
use super::upgrade::*;
use crate::{
    launcher::{
        app_state::{self, AntiCheat, Game, ReadyItem, Session},
        install::*,
    },
    updater::helper::Job,
};

/// The Ready step with the fixes setup found for the Zero Hour folder: write access (Admin)
/// when `access`, the INI fix when `ini`, and the folder blocked when `blocked`.
pub(super) fn ready_with_fixes(fx: &Fixture, access: bool, ini: bool, blocked: bool) -> Session {
    let mut session = ready(fx, AntiCheat::GeneralsOnline, true);
    session.fixes = app_state::CommonFixes {
        write_access: if access { vec![Game::ZeroHour] } else { vec![] },
        ini: if ini {
            vec![app_state::IniFix {
                game: Game::ZeroHour,
                files: vec![fx.zero_hour.join("990_Decals.big")],
                blocked,
            }]
        } else {
            vec![]
        },
        ..app_state::CommonFixes::default()
    };
    session
}

/// The retail INI fix runs for both games, Generals first, after the administrator part.
#[test]
fn the_ini_fix_runs_for_each_game_it_was_found_for() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let mut session = ready_with_fixes(&fx, false, true, false);
    session.fixes.ini.insert(
        0,
        app_state::IniFix {
            game: Game::Generals,
            files: vec![fx.generals.join("!Mod.big")],
            blocked: false,
        },
    );
    let plan = Plan::from_session(&session).unwrap();
    assert_eq!(
        plan.ini_fix,
        [
            (Game::Generals, fx.generals.clone()),
            (Game::ZeroHour, fx.zero_hour.clone())
        ]
    );
    let (outcome, events) = install(&fx, &session, &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(
        system.calls(),
        [
            Call::FixIni(Game::Generals, fx.generals.clone()),
            Call::FixIni(Game::ZeroHour, fx.zero_hour.clone())
        ]
    );
    assert_eq!(line_states(&plan, &events)[0], LineState::Done);
    // A blocked game is left out, and the other one still runs.
    session.fixes.ini[1].blocked = true;
    let plan = Plan::from_session(&session).unwrap();
    assert_eq!(plan.ini_fix, [(Game::Generals, fx.generals.clone())]);
}

/// An upgrade runs no INI fix and lists no fix row.
#[test]
fn an_upgrade_runs_no_ini_fix() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let mut session = upgrade(&fx, false, Some(AntiCheat::GeneralsOnline));
    session.fixes = ready_with_fixes(&fx, false, true, false).fixes;
    session.fixes.changed_archives = vec![fx.zero_hour.join("INIZH.big")];
    let plan = Plan::from_session(&session).unwrap();
    assert!(plan.ini_fix.is_empty());
    assert!(!plan.steps.iter().any(|s| s.item == ReadyItem::CommonFixes));
    install(&fx, &session, &system);
    assert!(!system.calls().iter().any(|c| matches!(c, Call::FixIni(..))));
}

fn line_states(plan: &Plan, events: &[Event]) -> Vec<LineState> {
    let mut tracker = Tracker::new(plan);
    for &event in events {
        tracker.apply(event);
    }
    tracker.states
}

/// The folder access job is the one prompt, and the INI fix runs unelevated before the launcher line.
#[test]
fn write_access_then_the_ini_fix_run_before_the_launcher_line() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let session = ready_with_fixes(&fx, true, true, false);
    let plan = Plan::from_session(&session).unwrap();
    assert_eq!(plan.jobs, [Job::GrantZeroHourFolderAccess]);
    assert_eq!(plan.ini_fix, [(Game::ZeroHour, fx.zero_hour.clone())]);
    let (outcome, events) = install(&fx, &session, &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(!finished.ini_fix_failed);
    assert_eq!(
        system.calls(),
        [
            Call::Elevate(vec![Job::GrantZeroHourFolderAccess]),
            Call::Stage(Job::GrantZeroHourFolderAccess),
            Call::Run(Job::GrantZeroHourFolderAccess),
            Call::Finish,
            Call::End,
            Call::FixIni(Game::ZeroHour, fx.zero_hour.clone()),
        ]
    );
    // The fix line stays Working between its job and the INI fix, then Done.
    let fix_line = plan
        .steps
        .iter()
        .position(|s| s.item == ReadyItem::CommonFixes)
        .unwrap();
    assert_eq!(fix_line, 0);
    let fix_events: Vec<LineState> = events
        .iter()
        .filter_map(|e| match e {
            Event::Line(i, state) if *i == fix_line => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(
        fix_events,
        [LineState::Working, LineState::Working, LineState::Done]
    );
    assert_eq!(
        line_states(&plan, &events),
        [
            LineState::Done,
            LineState::Done,
            LineState::Later,
            LineState::Later,
            LineState::Done
        ]
    );
    assert!(written(&fx).contains(&"install store".to_owned()));
}

/// The INI fix alone (a writable folder): no prompt, the fix runs before the launcher line.
#[test]
fn the_ini_fix_alone_needs_no_prompt() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let session = ready_with_fixes(&fx, false, true, false);
    let plan = Plan::from_session(&session).unwrap();
    assert!(!plan.needs_admin());
    let (outcome, events) = install(&fx, &session, &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(
        system.calls(),
        [Call::FixIni(Game::ZeroHour, fx.zero_hour.clone())]
    );
    assert_eq!(line_states(&plan, &events)[0], LineState::Done);
}

/// A failed INI fix does not fail the install (L32).
#[test]
fn a_failed_ini_fix_leaves_the_install_finished() {
    let fx = fixture();
    let mut system = FakeSystem::accepting();
    system.ini_fails = Some("990_Decals.big: access denied".into());
    let session = ready_with_fixes(&fx, true, true, false);
    let plan = Plan::from_session(&session).unwrap();
    let (outcome, events) = install(&fx, &session, &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}");
    };
    assert!(finished.ini_fix_failed);
    let states = line_states(&plan, &events);
    assert_eq!(states[0], LineState::Failed);
    assert_eq!(states[1], LineState::Done);
    assert!(written(&fx).contains(&"install store".to_owned()));
}

/// A failed folder access job fails the install and writes nothing, so the INI fix is skipped (B1).
#[test]
fn a_failed_folder_access_job_writes_nothing_and_skips_the_ini_fix() {
    let fx = fixture();
    let system = FakeSystem::answering(|job, _| Ok(failed(job)));
    let session = ready_with_fixes(&fx, true, true, false);
    let (outcome, _) = install(&fx, &session, &system);
    assert!(
        matches!(outcome, Outcome::Failed { line: 0, .. }),
        "{outcome:?}"
    );
    assert!(!system.calls().iter().any(|c| matches!(c, Call::FixIni(..))));
    assert!(written(&fx).is_empty(), "{:?}", written(&fx));
}

/// A folder setup cannot make writable: no prompt, no INI fix, the line is Skipped.
#[test]
fn a_folder_setup_cannot_fix_is_skipped() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let session = ready_with_fixes(&fx, false, true, true);
    let plan = Plan::from_session(&session).unwrap();
    assert!(plan.ini_fix.is_empty());
    assert!(!plan.needs_admin());
    let (outcome, events) = install(&fx, &session, &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert!(system.calls().is_empty());
    assert_eq!(line_states(&plan, &events)[0], LineState::Skipped);
}

/// The jobs name exactly the games whose folder setup expects the helper to open (B2).
#[test]
fn one_folder_access_job_per_selected_game() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let mut session = ready_with_fixes(&fx, true, false, false);
    session.fixes.write_access = vec![Game::ZeroHour, Game::Generals];
    let plan = Plan::from_session(&session).unwrap();
    assert_eq!(
        plan.jobs,
        [
            Job::GrantGeneralsFolderAccess,
            Job::GrantZeroHourFolderAccess
        ]
    );
    let (outcome, events) = install(&fx, &session, &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    let fix_events: Vec<LineState> = events
        .iter()
        .filter_map(|e| match e {
            Event::Line(0, state) => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(
        fix_events,
        [LineState::Working, LineState::Working, LineState::Done]
    );
    // Only Zero Hour selected: the Generals job is never asked for.
    let session = ready_with_fixes(&fx, true, false, false);
    let plan = Plan::from_session(&session).unwrap();
    assert_eq!(plan.jobs, [Job::GrantZeroHourFolderAccess]);
}

#[test]
fn without_fixes_the_plan_is_unchanged() {
    let fx = fixture();
    let session = ready(&fx, AntiCheat::Easy, false);
    let plan = Plan::from_session(&session).unwrap();
    assert_eq!(plan.jobs, [Job::InstallRuntime, Job::InstallEac]);
    assert!(plan.ini_fix.is_empty());
    assert!(!plan.steps.iter().any(|s| s.item == ReadyItem::CommonFixes));
}
