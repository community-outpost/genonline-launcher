//! The game asks the launcher to start it again, for example after the player changed the
//! renderer, by exiting with [`RELAUNCH_EXIT_CODE`].

use std::time::{Duration, Instant};

/// The exit code a Play client ends with to be started again: "GO" in ASCII.
pub const RELAUNCH_EXIT_CODE: i32 = 0x474F;

/// A relaunch within this time of the previous one is refused, so a client that keeps asking
/// cannot loop.
pub const RELAUNCH_MIN_INTERVAL: Duration = Duration::from_secs(30);

/// What the launcher does with a relaunch request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelaunchDecision {
    /// Start the game through the path Update and play and `--play` take.
    Start,
    /// A game still runs, so nothing starts.
    GameRunning,
    /// The previous relaunch is less than [`RELAUNCH_MIN_INTERVAL`] old, so this one could be a loop.
    TooSoon,
}

/// When the launcher last started the game again on its request.
#[derive(Debug, Default)]
pub struct RelaunchGuard {
    last: Option<Instant>,
}

impl RelaunchGuard {
    /// Decides a request that arrives at `now`. Only a [`RelaunchDecision::Start`] counts as a
    /// relaunch for the interval.
    pub fn decide(&mut self, game_running: bool, now: Instant) -> RelaunchDecision {
        if game_running {
            return RelaunchDecision::GameRunning;
        }
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < RELAUNCH_MIN_INTERVAL)
        {
            return RelaunchDecision::TooSoon;
        }
        self.last = Some(now);
        RelaunchDecision::Start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relaunch_within_the_interval_of_the_previous_one_is_refused() {
        use RelaunchDecision::*;
        let mut guard = RelaunchGuard::default();
        let start = Instant::now();
        assert_eq!(guard.decide(false, start), Start);
        assert_eq!(guard.decide(false, start + Duration::from_secs(1)), TooSoon);
        let edge = start + RELAUNCH_MIN_INTERVAL;
        assert_eq!(
            guard.decide(false, edge - Duration::from_millis(1)),
            TooSoon
        );
        assert_eq!(guard.decide(false, edge), Start);
        // The refused requests did not move the start of the interval.
        assert_eq!(guard.decide(false, edge + Duration::from_secs(29)), TooSoon);
        assert_eq!(guard.decide(false, edge + RELAUNCH_MIN_INTERVAL), Start);
    }

    #[test]
    fn a_running_game_refuses_a_relaunch_without_using_the_interval() {
        use RelaunchDecision::*;
        let mut guard = RelaunchGuard::default();
        let start = Instant::now();
        assert_eq!(guard.decide(true, start), GameRunning);
        assert_eq!(guard.decide(false, start + Duration::from_secs(1)), Start);
        assert_eq!(
            guard.decide(true, start + Duration::from_secs(2)),
            GameRunning
        );
    }

    #[test]
    fn the_exit_code_is_go_in_ascii() {
        assert_eq!(RELAUNCH_EXIT_CODE, 18255);
        assert_eq!(RELAUNCH_EXIT_CODE.to_be_bytes()[2..], *b"GO");
    }
}
