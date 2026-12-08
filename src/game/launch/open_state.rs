//! The warning for a game-open state that persists.

use std::time::{Duration, Instant};

/// The game-open state counts as "persisted" after this long.
pub const OPEN_STATE_WARNING_AFTER: Duration = Duration::from_secs(10);

/// When the home has shown the game-running state for more than 10 s, one warning with the
/// process list is logged. The clock restarts whenever the state flips or the game is launched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenStateWatch {
    started: Option<Instant>,
    logged: bool,
}

impl OpenStateWatch {
    /// The running state changed (a poll, or the launcher started the game).
    pub fn state_changed(&mut self, running: bool, now: Instant) {
        self.started = running.then_some(now);
        self.logged = false;
    }

    /// One 1 s tick with the current state. True exactly once per running state, at the first
    /// tick that is at least 10 s after the state began.
    pub fn tick(&mut self, running: bool, now: Instant) -> bool {
        let Some(started) = self.started else {
            return false;
        };
        if !running
            || self.logged
            || now.saturating_duration_since(started) < OPEN_STATE_WARNING_AFTER
        {
            return false;
        }
        self.logged = true;
        true
    }
}

pub fn open_state_warning(description: &str) -> String {
    format!(
        "Game-open state persisted for more than {} seconds: {description}",
        OPEN_STATE_WARNING_AFTER.as_secs()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_open_state_warning_is_logged_once_after_ten_seconds() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut watch = OpenStateWatch::default();
        assert!(!watch.tick(false, at(30)));
        watch.state_changed(true, at(0));
        assert!(!watch.tick(true, at(1)));
        assert!(!watch.tick(true, at(9)));
        // A tick under 10 s does not log, but the tick at 10 s logs once.
        assert!(watch.tick(true, at(10)));
        assert!(!watch.tick(true, at(11)));
        assert!(!watch.tick(true, at(60)));
        // A new running state starts the clock again.
        watch.state_changed(false, at(61));
        assert!(!watch.tick(false, at(100)));
        watch.state_changed(true, at(100));
        assert!(!watch.tick(true, at(109)));
        assert!(watch.tick(true, at(110)));
        // The game ended before the tick: no warning.
        watch.state_changed(true, at(200));
        assert!(!watch.tick(false, at(220)));
    }

    #[test]
    fn the_open_state_warning_has_the_csharp_text() {
        assert_eq!(
            open_state_warning("genonline_zerohour (101)"),
            "Game-open state persisted for more than 10 seconds: genonline_zerohour (101)"
        );
    }
}
