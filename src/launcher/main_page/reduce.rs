use super::{
    Effect, Event, LauncherStage, LauncherUpdate, MainPage, Network, RESTART_COUNTDOWN,
    RuntimeStage, RuntimeState,
};
use crate::{
    platform::vcruntime::{RuntimeAction, RuntimeStatus},
    updater::{
        Progress,
        selfupdate::{FailureKind, Version},
    },
};

impl MainPage {
    /// The launcher release check, which Play waits for.
    fn start_launcher_check(&mut self, effects: &mut Vec<Effect>) {
        if self.launcher_check_in_flight
            || self.game_running
            || matches!(self.launcher, LauncherUpdate::Updating { .. })
        {
            return;
        }
        self.launcher_check_in_flight = true;
        if matches!(
            self.launcher,
            LauncherUpdate::Idle | LauncherUpdate::UpToDate | LauncherUpdate::Unavailable
        ) {
            self.launcher = LauncherUpdate::Checking;
        }
        effects.push(Effect::CheckLauncher);
    }

    /// Starts a required launcher update, unless the game runs or something else is installing
    /// (then it waits as `Required`).
    fn start_launcher_update(&mut self, version: Version, effects: &mut Vec<Effect>) {
        if self.game_running || self.busy() {
            self.launcher = LauncherUpdate::Required(version);
            return;
        }
        self.launcher = LauncherUpdate::Updating {
            version,
            stage: LauncherStage::Downloading {
                received: 0,
                total: 0,
            },
        };
        effects.push(Effect::StartLauncherUpdate(version));
    }

    fn start_repair(&mut self, effects: &mut Vec<Effect>) {
        effects.push(Effect::RepairClient);
    }

    fn start_fetch(&mut self, effects: &mut Vec<Effect>) {
        if self.stats_in_flight || self.game_running {
            return;
        }
        self.stats_in_flight = true;
        effects.push(Effect::FetchStats);
    }

    pub fn reduce(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        match event {
            Event::Entered { game_running } => {
                let plugin_repair_wanted = self.plugin_repair_wanted;
                *self = Self::default();
                self.game_running = game_running;
                self.client_running = game_running;
                self.plugin_repair_wanted = plugin_repair_wanted;
                // Game running: neither the stats load nor the launcher check starts.
                self.start_fetch(&mut effects);
                self.start_launcher_check(&mut effects);
            }
            Event::RefreshTick => {
                // This only re-runs the load, so the visible state does not flip back to "checking".
                self.start_fetch(&mut effects);
            }
            Event::StatsSucceeded {
                stats,
                protocol_label,
                latency_ms,
            } => {
                self.stats_in_flight = false;
                let back_online = self.network != Network::Online;
                self.network = Network::Online;
                // A failed check is not retried by itself, so the network coming back runs it again.
                if back_online && self.launcher == LauncherUpdate::Unavailable {
                    self.start_launcher_check(&mut effects);
                }
                self.stats = Some(stats);
                self.protocol_label = Some(protocol_label);
                self.latency_ms = Some(latency_ms);
            }
            Event::StatsFailed => {
                self.stats_in_flight = false;
                self.network = Network::Unavailable;
                self.stats = None;
                self.protocol_label = None;
                self.latency_ms = None;
            }
            Event::GameRunning(_) | Event::RetailRunning(_) => {
                match event {
                    Event::GameRunning(running) => self.client_running = running,
                    Event::RetailRunning(retail) => self.retail = retail,
                    _ => {}
                }
                let running = self.client_running || self.retail.is_some();
                if running == self.game_running {
                    return effects;
                }
                self.game_running = running;
                if !running {
                    // Game exit: back to "checking network", refresh the facts, the stats and
                    // the launcher check.
                    self.network = Network::Checking;
                    effects.push(Effect::RefreshHome);
                    self.start_fetch(&mut effects);
                    self.start_launcher_check(&mut effects);
                }
            }
            Event::RepairRequested => {
                if !self.game_running && !self.busy() && !self.launcher_blocks() {
                    self.start_repair(&mut effects);
                }
            }
            Event::PluginRepairNeeded => self.plugin_repair_wanted = true,
            Event::CancelRequested => {
                let runtime_download = matches!(
                    self.runtime,
                    RuntimeState::Installing {
                        stage: RuntimeStage::Downloading { .. } | RuntimeStage::Verifying,
                        ..
                    }
                );
                if runtime_download {
                    effects.push(Effect::CancelUpdate);
                }
            }
            Event::RuntimeChecked(status) => {
                // The install in progress owns the state, which ends in a relaunch or an event.
                if self.runtime.installing() {
                    return effects;
                }
                self.runtime = match status {
                    RuntimeStatus::Present { .. } => RuntimeState::Ready,
                    RuntimeStatus::Outdated { .. } | RuntimeStatus::Missing => {
                        let failure = match &self.runtime {
                            RuntimeState::Needed { failure, .. } => failure.clone(),
                            _ => None,
                        };
                        RuntimeState::Needed {
                            outdated: matches!(status, RuntimeStatus::Outdated { .. }),
                            failure,
                        }
                    }
                };
            }
            Event::RuntimeInstallRequested(action) => {
                if self.game_running || self.busy() || self.launcher_blocks() {
                    return effects;
                }
                let outdated = matches!(self.runtime, RuntimeState::Needed { outdated: true, .. });
                self.runtime = RuntimeState::Installing {
                    stage: RuntimeStage::Downloading {
                        received: 0,
                        total: 0,
                    },
                    action,
                    outdated,
                };
                effects.push(Effect::StartRuntimeInstall(action));
            }
            Event::RuntimeProgress(progress) => {
                if let RuntimeState::Installing { stage, .. } = &mut self.runtime
                    && *stage != RuntimeStage::Applying
                {
                    *stage = match progress {
                        Progress::Downloading { received, total } => {
                            RuntimeStage::Downloading { received, total }
                        }
                        Progress::Verifying => RuntimeStage::Verifying,
                        Progress::WaitingForPermission => RuntimeStage::WaitingForPermission,
                    };
                }
            }
            Event::RuntimeHelperStarted => {
                if let RuntimeState::Installing { stage, .. } = &mut self.runtime {
                    *stage = RuntimeStage::Applying;
                    effects.push(Effect::ExitForHelper);
                }
            }
            Event::RuntimeInstallFailed { message, cancelled } => {
                if let RuntimeState::Installing {
                    action, outdated, ..
                } = self.runtime
                {
                    // A repair started while the runtime is present goes back to "ready", and a missing runtime is offered again with the reason unless the user declined.
                    self.runtime = match action {
                        RuntimeAction::Repair => RuntimeState::Ready,
                        RuntimeAction::Install => RuntimeState::Needed {
                            outdated,
                            failure: (!cancelled).then_some(message),
                        },
                    };
                }
            }
            Event::LastRuntimeFailed { message } => {
                if let RuntimeState::Needed { failure, .. } = &mut self.runtime {
                    *failure = Some(message);
                }
            }
            Event::LauncherChecked(found) => {
                self.launcher_check_in_flight = false;
                let retry = std::mem::take(&mut self.launcher_retry_requested);
                match (found, &self.launcher) {
                    (_, LauncherUpdate::Updating { .. }) => {}
                    // A version that failed is not retried by itself (no restart loop), only
                    // after a click.
                    (
                        Some(version),
                        LauncherUpdate::Failed {
                            version: failed, ..
                        },
                    ) if *failed == version && !retry => {}
                    (Some(version), _) => self.start_launcher_update(version, &mut effects),
                    (None, _) => self.launcher = LauncherUpdate::UpToDate,
                }
            }
            Event::LauncherCheckFailed => {
                self.launcher_check_in_flight = false;
                self.launcher_retry_requested = false;
                // Unreachable or invalid: nothing to install, the game's offline rules apply.
                if matches!(
                    self.launcher,
                    LauncherUpdate::Checking | LauncherUpdate::Idle
                ) {
                    self.launcher = LauncherUpdate::Unavailable;
                }
            }
            Event::LauncherUpdateRequested => {
                if self.game_running || self.busy() {
                    return effects;
                }
                match &self.launcher {
                    // Found by this run's check: its release is known.
                    LauncherUpdate::Required(version) => {
                        let version = *version;
                        self.start_launcher_update(version, &mut effects);
                    }
                    // The failure may come from the previous run, or this run's check may have
                    // failed since: read the release again, then install it.
                    LauncherUpdate::Failed { .. } if !self.launcher_check_in_flight => {
                        self.launcher_retry_requested = true;
                        self.start_launcher_check(&mut effects);
                    }
                    _ => {}
                }
            }
            Event::LauncherProgress(progress) => {
                if let LauncherUpdate::Updating { stage, .. } = &mut self.launcher
                    && !matches!(stage, LauncherStage::Restarting { .. })
                {
                    match progress {
                        Progress::Downloading { received, total } => {
                            *stage = LauncherStage::Downloading { received, total };
                        }
                        Progress::Verifying => *stage = LauncherStage::Verifying,
                        // The launcher update never asks for administrator rights.
                        Progress::WaitingForPermission => {}
                    }
                }
            }
            Event::LauncherRestarting => {
                if let LauncherUpdate::Updating { stage, .. } = &mut self.launcher {
                    *stage = LauncherStage::Restarting {
                        seconds: RESTART_COUNTDOWN,
                    };
                    effects.push(Effect::ScheduleRestartTick);
                }
            }
            Event::LauncherRestartTick | Event::LauncherRestartNow => {
                let now = matches!(event, Event::LauncherRestartNow);
                if let LauncherUpdate::Updating {
                    stage: LauncherStage::Restarting { seconds },
                    ..
                } = &mut self.launcher
                    && *seconds > 0
                {
                    *seconds = if now { 0 } else { *seconds - 1 };
                    effects.push(if *seconds == 0 {
                        Effect::ExitForHelper
                    } else {
                        Effect::ScheduleRestartTick
                    });
                }
            }
            Event::LauncherUpdateFailed { reason } => {
                if let LauncherUpdate::Updating { version, .. } = self.launcher {
                    self.launcher = LauncherUpdate::Failed { version, reason };
                }
            }
            // The replacing copy reports only a text, so its failure has no finer kind.
            Event::LastLauncherUpdateFailed { version } => {
                if !matches!(self.launcher, LauncherUpdate::Updating { .. }) {
                    self.launcher = LauncherUpdate::Failed {
                        version,
                        reason: FailureKind::Other,
                    };
                }
            }
        }
        // After the launcher check answered, so it never runs ahead of it.
        if self.plugin_repair_wanted
            && !matches!(
                self.launcher,
                LauncherUpdate::Idle | LauncherUpdate::Checking
            )
            && !self.game_running
            && !self.busy()
            && !self.launcher_blocks()
        {
            self.plugin_repair_wanted = false;
            self.start_repair(&mut effects);
        }
        effects
    }
}
