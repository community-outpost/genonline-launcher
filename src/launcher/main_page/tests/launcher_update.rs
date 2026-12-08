use super::*;

#[test]
fn the_launcher_check_comes_before_play() {
    let mut page = checking_launcher();
    assert_eq!(page.launcher, LauncherUpdate::Checking);
    assert_eq!(page.primary(), (Primary::Play, false));
    assert!(!page.can_play());
    assert_eq!(page.auto_launch(), AutoLaunch::Wait);
    // Nothing else may start before the launcher is known to be current.
    assert!(page.reduce(Event::RepairRequested).is_empty());
    assert!(
        page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install))
            .is_empty()
    );
    // Up to date: Play opens.
    assert!(page.reduce(Event::LauncherChecked(None)).is_empty());
    assert_eq!(page.launcher, LauncherUpdate::UpToDate);
    assert_eq!(page.primary(), (Primary::Play, true));
}

#[test]
fn a_newer_launcher_installs_itself_at_once_and_blocks_everything_else() {
    let mut page = checking_launcher();
    assert_eq!(
        page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
        [Effect::StartLauncherUpdate(v("1.0.14"))]
    );
    assert!(matches!(
        page.launcher,
        LauncherUpdate::Updating { version, stage: LauncherStage::Downloading { .. } }
            if version == v("1.0.14")
    ));
    // No skip: no Play, no game update check, no Repair, no runtime, no Options, no cancel.
    assert_eq!(page.primary(), (Primary::Play, false));
    assert_eq!(page.secondary(), (Secondary::None, false));
    assert!(page.busy() && !page.options_enabled() && !page.can_play());
    assert!(page.reduce(Event::RepairRequested).is_empty());
    assert!(
        page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install))
            .is_empty()
    );
    assert!(page.reduce(Event::CancelRequested).is_empty());
    assert_eq!(page.auto_launch(), AutoLaunch::Cancel);
    page.reduce(Event::LauncherProgress(Progress::Downloading {
        received: 5,
        total: 10,
    }));
    page.reduce(Event::LauncherProgress(Progress::Verifying));
    assert!(matches!(
        page.launcher,
        LauncherUpdate::Updating {
            stage: LauncherStage::Verifying,
            ..
        }
    ));
    // The replacing copy started: the launcher closes for it after the countdown.
    assert_eq!(
        page.reduce(Event::LauncherRestarting),
        [Effect::ScheduleRestartTick]
    );
    assert!(matches!(
        page.launcher,
        LauncherUpdate::Updating {
            stage: LauncherStage::Restarting { .. },
            ..
        }
    ));
    // Late progress cannot move it back.
    page.reduce(Event::LauncherProgress(Progress::Verifying));
    assert!(matches!(
        page.launcher,
        LauncherUpdate::Updating {
            stage: LauncherStage::Restarting { .. },
            ..
        }
    ));
}

/// S24: the launcher update shows only in its banner, and never takes Play or the line under it.
#[test]
fn the_launcher_update_never_takes_play_or_the_line_under_it() {
    let mut updating = checking_launcher();
    updating.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
    assert_eq!(updating.primary(), (Primary::Play, false));
    assert_eq!(updating.secondary(), (Secondary::None, false));

    let mut waiting = checking_launcher();
    waiting.reduce(Event::GameRunning(true));
    waiting.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
    waiting.reduce(Event::GameRunning(false));
    waiting.reduce(stats());
    assert_eq!(waiting.primary(), (Primary::Play, false));
    assert_eq!(waiting.secondary(), (Secondary::None, false));

    let mut failed = checking_launcher();
    failed.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
    failed.reduce(Event::LauncherUpdateFailed {
        reason: FailureKind::Signature,
    });
    failed.reduce(stats());
    assert_eq!(failed.primary(), (Primary::Play, true));
    assert_eq!(failed.secondary(), (Secondary::None, false));
    failed.reduce(Event::StatsFailed);
    assert_eq!(failed.primary(), (Primary::PlayOffline, true));
    assert_eq!(failed.secondary(), (Secondary::None, false));
}

/// S24: after the replacing copy starts, a short countdown runs, and Restart now closes the launcher at once.
#[test]
fn the_restart_counts_down_and_restart_now_closes_at_once() {
    let restarting = || {
        let mut page = checking_launcher();
        page.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
        assert_eq!(
            page.reduce(Event::LauncherRestarting),
            [Effect::ScheduleRestartTick]
        );
        page
    };
    let mut page = restarting();
    for left in (1..RESTART_COUNTDOWN).rev() {
        assert_eq!(
            page.reduce(Event::LauncherRestartTick),
            [Effect::ScheduleRestartTick]
        );
        assert_eq!(page.restart_countdown(), Some(left));
    }
    assert_eq!(
        page.reduce(Event::LauncherRestartTick),
        [Effect::ExitForHelper]
    );
    assert!(page.reduce(Event::LauncherRestartTick).is_empty());
    assert!(page.reduce(Event::LauncherRestartNow).is_empty());

    let mut page = restarting();
    assert_eq!(
        page.reduce(Event::LauncherRestartNow),
        [Effect::ExitForHelper]
    );
    assert!(page.reduce(Event::LauncherRestartTick).is_empty());
    assert!(page.reduce(Event::LauncherRestartNow).is_empty());
}

#[test]
fn an_unreachable_or_invalid_release_service_does_not_block() {
    let mut page = checking_launcher();
    assert!(page.reduce(Event::LauncherCheckFailed).is_empty());
    assert_eq!(page.launcher, LauncherUpdate::Unavailable);
    assert_eq!(page.primary(), (Primary::Play, true));
    // Fully offline: the game starts offline, as before.
    page.reduce(Event::StatsFailed);
    assert_eq!(page.primary(), (Primary::PlayOffline, true));
}

#[test]
fn a_failed_launcher_update_offers_play_anyway() {
    let mut page = checking_launcher();
    page.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
    assert!(
        page.reduce(Event::LauncherUpdateFailed {
            reason: FailureKind::Signature,
        })
        .is_empty()
    );
    assert_eq!(
        page.launcher,
        LauncherUpdate::Failed {
            version: v("1.0.14"),
            reason: FailureKind::Signature,
        }
    );
    assert_eq!(page.launcher_action(), Some((LauncherAction::Retry, true)));
    assert!(!page.busy() && page.options_enabled());
    // Repairs still wait for a current launcher.
    assert!(page.reduce(Event::RepairRequested).is_empty());
    assert_eq!(page.auto_launch(), AutoLaunch::Cancel);
    // Online: Play starts the installed game online (no dead end).
    page.reduce(stats());
    assert_eq!(page.primary(), (Primary::Play, true));
    assert!(page.can_play() && !page.offline());
    // Server unreachable: the installed game starts offline.
    page.reduce(Event::StatsFailed);
    assert_eq!(page.primary(), (Primary::PlayOffline, true));
    assert_eq!(page.secondary(), (Secondary::None, false));
    assert!(page.can_play() && page.offline());
    page.reduce(stats());
    assert_eq!(page.primary(), (Primary::Play, true));
    // Retry reads the release again (it may not be known in this run), then installs it,
    // even though that version failed before.
    assert_eq!(
        page.reduce(Event::LauncherUpdateRequested),
        [Effect::CheckLauncher]
    );
    assert_eq!(
        page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
        [Effect::StartLauncherUpdate(v("1.0.14"))]
    );
}

#[test]
fn nothing_starts_the_game_online_over_a_blocked_launcher() {
    // Every launch path (Play, the Retry of a launch error, Update and play) goes through
    // `can_play`: online it stays false while the launcher is being checked, updated or is
    // waiting. A failed launcher update is the exception (above).
    let mut failed = checking_launcher();
    failed.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
    failed.reduce(Event::LauncherUpdateFailed {
        reason: FailureKind::Other,
    });
    let mut waiting = checking_launcher();
    waiting.reduce(Event::GameRunning(true));
    waiting.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
    waiting.reduce(Event::GameRunning(false));
    waiting.reduce(stats());
    assert!(!waiting.can_play());
    // Offline, the installed game may start (without Easy Anti-Cheat).
    failed.reduce(Event::StatsFailed);
    assert!(failed.can_play() && failed.offline());
}

#[test]
fn retry_after_a_failed_check_reads_the_release_again() {
    // The previous run failed for 1.0.14 and this run's check failed too: the release is
    // unknown here, so Retry must check again instead of failing at once.
    let mut page = checking_launcher();
    page.reduce(Event::LastLauncherUpdateFailed {
        version: v("1.0.14"),
    });
    assert!(page.reduce(Event::LauncherCheckFailed).is_empty());
    assert_eq!(page.launcher_action(), Some((LauncherAction::Retry, true)));
    assert_eq!(
        page.reduce(Event::LauncherUpdateRequested),
        [Effect::CheckLauncher]
    );
    // A second click while it checks does nothing.
    assert!(page.reduce(Event::LauncherUpdateRequested).is_empty());
    assert_eq!(
        page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
        [Effect::StartLauncherUpdate(v("1.0.14"))]
    );
    // A retry whose check fails again stays a retry, and the next check is automatic-only.
    let mut down = checking_launcher();
    down.reduce(Event::LastLauncherUpdateFailed {
        version: v("1.0.14"),
    });
    down.reduce(Event::LauncherCheckFailed);
    down.reduce(Event::LauncherUpdateRequested);
    assert!(down.reduce(Event::LauncherCheckFailed).is_empty());
    assert_eq!(down.launcher_action(), Some((LauncherAction::Retry, true)));
    down.reduce(Event::GameRunning(true));
    down.reduce(Event::GameRunning(false));
    assert!(
        down.reduce(Event::LauncherChecked(Some(v("1.0.14"))))
            .is_empty()
    );
}

#[test]
fn a_version_that_failed_in_the_last_run_is_not_retried_automatically() {
    let mut page = checking_launcher();
    // The replacing copy reported a failure and started the old launcher again.
    assert!(
        page.reduce(Event::LastLauncherUpdateFailed {
            version: v("1.0.14"),
        })
        .is_empty()
    );
    // The same release is still offered: no loop, a Retry instead.
    assert!(
        page.reduce(Event::LauncherChecked(Some(v("1.0.14"))))
            .is_empty()
    );
    assert_eq!(page.launcher_action(), Some((LauncherAction::Retry, true)));
    // A newer release than the failed one starts by itself.
    let mut newer = checking_launcher();
    newer.reduce(Event::LastLauncherUpdateFailed {
        version: v("1.0.14"),
    });
    assert_eq!(
        newer.reduce(Event::LauncherChecked(Some(v("1.0.15")))),
        [Effect::StartLauncherUpdate(v("1.0.15"))]
    );
    // The failed release was withdrawn: nothing blocks any more.
    let mut withdrawn = checking_launcher();
    withdrawn.reduce(Event::LastLauncherUpdateFailed {
        version: v("1.0.14"),
    });
    assert!(withdrawn.reduce(Event::LauncherChecked(None)).is_empty());
}

#[test]
fn a_launcher_update_found_while_the_game_runs_waits_for_its_exit() {
    let mut page = checking_launcher();
    page.reduce(Event::GameRunning(true));
    assert!(
        page.reduce(Event::LauncherChecked(Some(v("1.0.14"))))
            .is_empty()
    );
    assert_eq!(page.launcher, LauncherUpdate::Required(v("1.0.14")));
    assert_eq!(page.primary(), (Primary::Busy, false));
    // Game exit: check again (a newer release may exist by now), then update.
    let effects = page.reduce(Event::GameRunning(false));
    assert_eq!(
        effects,
        [
            Effect::RefreshHome,
            Effect::FetchStats,
            Effect::CheckLauncher
        ]
    );
    assert_eq!(page.launcher_action(), Some((LauncherAction::Update, true)));
    assert_eq!(
        page.reduce(Event::LauncherChecked(Some(v("1.0.14")))),
        [Effect::StartLauncherUpdate(v("1.0.14"))]
    );
}

#[test]
fn the_game_exit_checks_the_launcher_before_the_game() {
    let mut page = entered();
    page.reduce(stats());
    page.reduce(Event::GameRunning(true));
    assert_eq!(
        page.reduce(Event::GameRunning(false)),
        [
            Effect::RefreshHome,
            Effect::FetchStats,
            Effect::CheckLauncher
        ]
    );
    assert!(page.reduce(Event::LauncherChecked(None)).is_empty());
}

#[test]
fn the_launcher_is_never_replaced_while_the_game_runs() {
    let mut page = checking_launcher();
    page.reduce(Event::LauncherChecked(Some(v("1.0.14"))));
    page.reduce(Event::LauncherUpdateFailed {
        reason: FailureKind::Other,
    });
    page.reduce(Event::GameRunning(true));
    assert!(page.reduce(Event::LauncherUpdateRequested).is_empty());
    assert_eq!(page.primary(), (Primary::Busy, false));
}
