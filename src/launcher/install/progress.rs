use super::plan::{LineState, Plan};
use crate::launcher::app_state::{AntiCheat, Game};
use std::{path::PathBuf, time::Duration};

/// What the Installing screen hears while the install runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Line(usize, LineState),
    /// The line being worked on (the item under the progress bar).
    Current(usize),
    /// The overall progress, 0 to 1.
    Fraction(f32),
    /// What the current line is doing now, which replaces the one before.
    Detail(Detail),
}

/// What one line of the Installing screen is doing, in plain words (`text::install_detail`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    /// Bytes received, bytes in all and bytes per second, where a speed of 0 is not known yet.
    Downloading {
        received: u64,
        total: u64,
        speed: u64,
    },
    /// Hashing the download and unpacking it.
    Verifying,
    RunningInstaller,
    InstallingService,
    RemovingOldLauncher,
    OpeningFolder(Game),
    MovingIni(Game),
    CopyingLauncher,
    Registering,
    CreatingShortcuts,
    SavingSettings,
    AllowingFirewall,
}

/// Turns the received byte counts of one download into [`Detail::Downloading`], at most once per 64 KiB.
#[derive(Default)]
pub(super) struct DownloadRate {
    shown: Option<u64>,
}

impl DownloadRate {
    const STEP: u64 = 64 * 1024;
    /// A speed over less time than this is not known yet.
    const SETTLE: Duration = Duration::from_millis(500);

    pub(super) fn detail(
        &mut self,
        received: u64,
        total: u64,
        elapsed: Duration,
    ) -> Option<Detail> {
        let block = received / Self::STEP;
        if self.shown == Some(block) && received < total {
            return None;
        }
        self.shown = Some(block);
        let millis = u64::try_from(elapsed.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        let speed = if elapsed < Self::SETTLE {
            0
        } else {
            received.saturating_mul(1000) / millis
        };
        Some(Detail::Downloading {
            received,
            total,
            speed,
        })
    }
}

/// The Finished screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    /// The launcher tab to open (Generals after a Generals-only setup).
    pub start_game: Game,
    pub start_menu_shortcut: bool,
    pub games: Vec<Game>,
    /// `None` after an upgrade from a launcher that recorded no anti-cheat choice.
    pub anticheat: Option<AntiCheat>,
    pub restart_required: bool,
    /// The Zero Hour folder setup saved, or `None` when Zero Hour was not set up.
    pub zero_hour: Option<PathBuf>,
    /// The INI fix failed, which does not fail the install and lets the launcher offer it again.
    pub ini_fix_failed: bool,
    /// The Visual C++ runtime could not be installed, which the launcher offers again before Play.
    pub runtime_failed: bool,
    /// Easy Anti-Cheat could not be installed, which Options offers again (Anti-cheat service, Install).
    pub eac_failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished(Finished),
    /// The administrator prompt was declined, and nothing changed.
    Declined,
    /// The line failed, and the setup was not saved.
    Failed {
        line: usize,
        message: String,
    },
    /// Cancel was clicked, and it stopped before `line`.
    Cancelled {
        line: usize,
    },
}

/// The live state of the Installing screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracker {
    pub states: Vec<LineState>,
    pub current: Option<usize>,
    /// What the current line is doing, which is cleared when the line changes or ends.
    pub detail: Option<Detail>,
    pub fraction: f32,
}

impl Tracker {
    pub fn new(plan: &Plan) -> Self {
        Self {
            states: plan.initial_states(),
            current: None,
            detail: None,
            fraction: 0.0,
        }
    }

    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Line(index, state) => {
                if let Some(slot) = self.states.get_mut(index) {
                    *slot = state;
                }
                if state != LineState::Working && self.current == Some(index) {
                    self.detail = None;
                }
            }
            Event::Current(index) => {
                self.current = Some(index);
                self.detail = None;
            }
            Event::Detail(detail) => self.detail = Some(detail),
            Event::Fraction(value) => self.fraction = value.clamp(0.0, 1.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> Tracker {
        Tracker {
            states: vec![LineState::Waiting; 3],
            current: None,
            detail: None,
            fraction: 0.0,
        }
    }

    #[test]
    fn the_speed_is_unknown_at_first_and_the_updates_are_throttled() {
        let mut rate = DownloadRate::default();
        let total = 10 * 1024 * 1024;
        assert_eq!(
            rate.detail(0, total, Duration::ZERO),
            Some(Detail::Downloading {
                received: 0,
                total,
                speed: 0
            })
        );
        assert_eq!(rate.detail(1000, total, Duration::from_millis(100)), None);
        assert_eq!(
            rate.detail(2 * 1024 * 1024, total, Duration::from_secs(2)),
            Some(Detail::Downloading {
                received: 2 * 1024 * 1024,
                total,
                speed: 1024 * 1024
            })
        );
        assert!(rate.detail(total, total, Duration::from_secs(4)).is_some());
        assert!(rate.detail(total, total, Duration::from_secs(5)).is_some());
    }

    #[test]
    fn the_detail_belongs_to_the_line_being_worked_on() {
        let mut tracker = tracker();
        tracker.apply(Event::Current(1));
        tracker.apply(Event::Line(1, LineState::Working));
        tracker.apply(Event::Detail(Detail::Verifying));
        assert_eq!(tracker.detail, Some(Detail::Verifying));
        tracker.apply(Event::Line(1, LineState::Working));
        assert_eq!(tracker.detail, Some(Detail::Verifying));
        tracker.apply(Event::Line(1, LineState::Failed));
        assert_eq!(tracker.detail, None);
        tracker.apply(Event::Detail(Detail::Registering));
        tracker.apply(Event::Line(0, LineState::Done));
        assert_eq!(tracker.detail, Some(Detail::Registering));
        tracker.apply(Event::Current(2));
        assert_eq!(tracker.detail, None);
        assert_eq!(
            tracker.states,
            [LineState::Done, LineState::Failed, LineState::Waiting]
        );
    }

    #[test]
    fn each_row_ends_done_failed_or_skipped() {
        let mut tracker = tracker();
        for (index, state) in [
            (0, LineState::Done),
            (1, LineState::Failed),
            (2, LineState::Skipped),
        ] {
            tracker.apply(Event::Current(index));
            tracker.apply(Event::Line(index, LineState::Working));
            tracker.apply(Event::Line(index, state));
        }
        assert_eq!(
            tracker.states,
            [LineState::Done, LineState::Failed, LineState::Skipped]
        );
        assert_eq!(tracker.detail, None);
    }
}
