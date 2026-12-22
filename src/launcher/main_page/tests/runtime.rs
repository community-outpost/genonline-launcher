use super::*;

use crate::platform::vcruntime::{RuntimeAction, RuntimeStatus, RuntimeVersion};

fn present() -> RuntimeStatus {
    RuntimeStatus::Present {
        version: RuntimeVersion::new(14, 51, 36247),
    }
}

fn outdated() -> RuntimeStatus {
    RuntimeStatus::Outdated {
        version: RuntimeVersion::new(14, 30, 1),
    }
}

/// A page that finished its checks, online and up to date, with the runtime result applied.
fn with_runtime(status: RuntimeStatus) -> MainPage {
    let mut page = entered();
    page.reduce(stats());
    page.reduce(Event::RuntimeChecked(status));
    page
}

#[test]
fn a_present_runtime_leaves_play_alone() {
    for status in [None, Some(present())] {
        let mut page = entered();
        page.reduce(stats());
        if let Some(status) = status {
            page.reduce(Event::RuntimeChecked(status));
        }
        assert_eq!(page.primary(), (Primary::Play, true));
        assert_eq!(page.secondary(), (Secondary::None, false));
        assert!(!page.runtime_needed());
    }
}

#[test]
fn a_missing_or_outdated_runtime_is_offered_before_play() {
    for status in [RuntimeStatus::Missing, outdated()] {
        let page = with_runtime(status);
        assert_eq!(page.primary(), (Primary::InstallRuntime, true));
        // The way around it: the same pattern as the interrupted update.
        assert_eq!(page.secondary(), (Secondary::PlayAnyway, true));
        assert!(page.runtime_needed());
        assert!(page.can_play());
        assert!(page.options_enabled());
    }
    assert_eq!(
        with_runtime(outdated()).runtime,
        RuntimeState::Needed {
            outdated: true,
            failure: None
        }
    );
}

#[test]
fn the_runtime_offer_waits_for_the_launcher_check() {
    // While the launcher check runs, Play stays disabled.
    let mut checking = MainPage::default();
    checking.reduce(Event::Entered {
        game_running: false,
    });
    checking.reduce(Event::RuntimeChecked(RuntimeStatus::Missing));
    assert_eq!(checking.primary(), (Primary::Play, false));
    // Once it answered the runtime is offered before Play.
    checking.reduce(Event::LauncherChecked(None));
    checking.reduce(stats());
    assert_eq!(checking.primary(), (Primary::InstallRuntime, true));
}

#[test]
fn nothing_is_installed_without_a_request() {
    let mut page = entered();
    // Detecting a missing runtime only changes what is offered: no effect.
    assert!(
        page.reduce(Event::RuntimeChecked(RuntimeStatus::Missing))
            .is_empty()
    );
    assert!(page.reduce(Event::RefreshTick).len() <= 1);
    assert!(matches!(page.runtime, RuntimeState::Needed { .. }));
}

#[test]
fn the_request_starts_one_installation_and_blocks_the_rest() {
    let mut page = with_runtime(RuntimeStatus::Missing);
    assert_eq!(
        page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install)),
        [Effect::StartRuntimeInstall(RuntimeAction::Install)]
    );
    assert!(page.runtime.installing() && page.busy());
    assert_eq!(page.primary(), (Primary::Busy, false));
    assert!(!page.can_play());
    assert!(!page.options_enabled());
    // A second click and a repair do nothing meanwhile.
    assert!(
        page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install))
            .is_empty()
    );
    assert!(page.reduce(Event::RepairRequested).is_empty());
    // Download and verification can be cancelled, the prompt and the helper cannot.
    assert_eq!(page.secondary(), (Secondary::Cancel, true));
    assert_eq!(page.reduce(Event::CancelRequested), [Effect::CancelUpdate]);
    page.reduce(Event::RuntimeProgress(Progress::Downloading {
        received: 5,
        total: 10,
    }));
    assert_eq!(
        page.runtime,
        RuntimeState::Installing {
            stage: RuntimeStage::Downloading {
                received: 5,
                total: 10
            },
            action: RuntimeAction::Install,
            outdated: false,
        }
    );
    page.reduce(Event::RuntimeProgress(Progress::WaitingForPermission));
    assert_eq!(page.secondary(), (Secondary::None, false));
    assert!(page.reduce(Event::CancelRequested).is_empty());
    // A registry read during the installation does not change the state.
    assert!(
        page.reduce(Event::RuntimeChecked(RuntimeStatus::Missing))
            .is_empty()
    );
    assert!(page.runtime.installing());
    assert_eq!(
        page.reduce(Event::RuntimeHelperStarted),
        [Effect::ExitForHelper]
    );
    assert!(matches!(
        page.runtime,
        RuntimeState::Installing {
            stage: RuntimeStage::Applying,
            ..
        }
    ));
    // Late progress cannot move it back.
    page.reduce(Event::RuntimeProgress(Progress::Verifying));
    assert!(matches!(
        page.runtime,
        RuntimeState::Installing {
            stage: RuntimeStage::Applying,
            ..
        }
    ));
}

#[test]
fn a_failure_offers_the_runtime_again_with_the_reason() {
    let mut page = with_runtime(outdated());
    page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install));
    page.reduce(Event::RuntimeInstallFailed {
        message: "The game runtime could not be downloaded.".into(),
        cancelled: false,
    });
    assert_eq!(
        page.runtime,
        RuntimeState::Needed {
            outdated: true,
            failure: Some("The game runtime could not be downloaded.".into())
        }
    );
    assert_eq!(page.primary(), (Primary::InstallRuntime, true));
    // A registry read keeps the reason. A later success clears everything.
    page.reduce(Event::RuntimeChecked(outdated()));
    assert!(matches!(
        page.runtime,
        RuntimeState::Needed {
            failure: Some(_),
            ..
        }
    ));
    page.reduce(Event::RuntimeChecked(present()));
    assert_eq!(page.runtime, RuntimeState::Ready);
    assert_eq!(page.primary(), (Primary::Play, true));
}

#[test]
fn declining_the_prompt_or_cancelling_is_no_error() {
    let mut page = with_runtime(RuntimeStatus::Missing);
    page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install));
    page.reduce(Event::RuntimeInstallFailed {
        message: String::new(),
        cancelled: true,
    });
    assert_eq!(
        page.runtime,
        RuntimeState::Needed {
            outdated: false,
            failure: None
        }
    );
    assert_eq!(page.primary(), (Primary::InstallRuntime, true));
}

#[test]
fn a_repair_of_a_present_runtime_returns_to_ready() {
    let mut page = with_runtime(present());
    assert_eq!(
        page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Repair)),
        [Effect::StartRuntimeInstall(RuntimeAction::Repair)]
    );
    page.reduce(Event::RuntimeInstallFailed {
        message: "x".into(),
        cancelled: false,
    });
    assert_eq!(page.runtime, RuntimeState::Ready);
    assert_eq!(page.primary(), (Primary::Play, true));
}

#[test]
fn the_previous_runs_failure_attaches_to_a_missing_runtime_only() {
    let mut page = with_runtime(RuntimeStatus::Missing);
    page.reduce(Event::LastRuntimeFailed {
        message: "failed".into(),
    });
    assert!(matches!(
        page.runtime,
        RuntimeState::Needed {
            failure: Some(_),
            ..
        }
    ));
    // The runtime is there now (for example after a manual install): nothing to show.
    let mut ready = with_runtime(present());
    ready.reduce(Event::LastRuntimeFailed {
        message: "failed".into(),
    });
    assert_eq!(ready.runtime, RuntimeState::Ready);
}

#[test]
fn the_runtime_is_never_installed_while_the_game_runs() {
    let mut page = with_runtime(RuntimeStatus::Missing);
    page.reduce(Event::GameRunning(true));
    assert!(
        page.reduce(Event::RuntimeInstallRequested(RuntimeAction::Install))
            .is_empty()
    );
    assert!(!page.runtime.installing());
    assert_eq!(page.primary(), (Primary::Busy, false));
}

#[test]
fn a_start_by_itself_after_the_game_closed_waits_for_the_checks_that_follow() {
    let mut page = with_runtime(present());
    page.reduce(Event::GameRunning(true));
    assert_eq!(page.auto_launch(), AutoLaunch::Cancel);
    // The game exit checks the network and the launcher again.
    page.reduce(Event::GameRunning(false));
    assert_eq!(page.auto_launch(), AutoLaunch::Wait);
    page.reduce(stats());
    page.reduce(Event::LauncherChecked(None));
    assert_eq!(page.auto_launch(), AutoLaunch::Launch);
}

#[test]
fn update_and_play_never_starts_the_game_over_a_missing_runtime() {
    let mut page = with_runtime(RuntimeStatus::Missing);
    assert_eq!(page.auto_launch(), AutoLaunch::Cancel);
    page.reduce(Event::RuntimeChecked(present()));
    assert_eq!(page.auto_launch(), AutoLaunch::Launch);
}

#[test]
fn entering_the_home_forgets_the_runtime_until_it_is_read_again() {
    let mut page = with_runtime(RuntimeStatus::Missing);
    page.reduce(Event::Entered {
        game_running: false,
    });
    assert_eq!(page.runtime, RuntimeState::Unknown);
}
