//! Tracking the started game across the Easy Anti-Cheat hand-off.

use super::{
    names::is_bootstrapper_name,
    spawn::GameChild,
    table::{ProcessTable, game_window_visible, is_game_running, is_of, is_running_for},
};
use crate::game::detect::Game;
use std::time::SystemTime;

/// Consecutive quiet one-second polls after which a session counts as ended.
pub const QUIET_POLLS_TO_END: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameState {
    Idle,
    /// The launcher started the game at `since` and no game window is visible yet.
    Starting {
        since: SystemTime,
    },
    Running,
}

impl GameState {
    /// Starting or running: everything that waits for the game to close waits.
    pub fn running(self) -> bool {
        self != Self::Idle
    }
}

/// A session ends only after three consecutive polls in which the started process has exited and no game-named process exists.
/// This covers the Easy Anti-Cheat hand-off.
/// A session is starting until a game process, not a bootstrapper, shows a window.
/// A session whose game is known counts only the processes of that game.
/// Once the game window was seen, only the game itself keeps the session: the Easy Anti-Cheat
/// bootstrapper the launcher started may stay behind after the game exits (its first run under
/// Wine), so neither it nor the started child's handle counts then.
#[derive(Default)]
pub struct SessionTracker {
    child: Option<Box<dyn GameChild>>,
    /// The started child is an Easy Anti-Cheat bootstrapper, not the game.
    child_bootstraps: bool,
    quiet_polls: u8,
    started: Option<SystemTime>,
    window_seen: bool,
    game: Option<Game>,
    last: Option<GameState>,
    /// The exit code of a started game that ended before its window showed.
    early_exit: Option<i32>,
}

impl SessionTracker {
    /// Starts a session of `child`, which `bootstrapper` says is an Easy Anti-Cheat bootstrapper.
    pub fn start(&mut self, child: Box<dyn GameChild>, bootstrapper: bool) {
        self.child = Some(child);
        self.child_bootstraps = bootstrapper;
        self.quiet_polls = 0;
        self.started = Some(SystemTime::now());
        self.window_seen = false;
        self.game = None;
        self.early_exit = None;
    }

    /// The exit code of the last session's game when it ended before its window showed. A
    /// bootstrapper's code is Epic's own and is not reported.
    pub fn early_exit(&self) -> Option<i32> {
        self.early_exit
    }

    /// Names the game the started session plays.
    pub fn plays(&mut self, game: Game) {
        self.game = Some(game);
    }

    /// The state of `game` after a [`Self::poll`]: the session's own state when the session plays
    /// it, otherwise whether a client of that game runs (a lone bootstrapper does not).
    pub fn state_for(&self, table: &dyn ProcessTable, game: Game) -> GameState {
        match self.last {
            Some(state) if self.child.is_some() && self.game.is_none_or(|of| of == game) => state,
            _ if is_running_for(table, game) => GameState::Running,
            _ => GameState::Idle,
        }
    }

    pub fn has_session(&self) -> bool {
        self.child.is_some()
    }

    /// One poll of the session and of every game: running while any client or bootstrapper runs,
    /// which the checks before writing game files want.
    pub fn poll(&mut self, table: &dyn ProcessTable) -> GameState {
        let running = self.poll_running(table);
        let state = match self.started {
            Some(since) if self.child.is_some() && !self.window_seen => {
                self.window_seen = game_window_visible(table, self.game);
                if self.window_seen {
                    GameState::Running
                } else {
                    GameState::Starting { since }
                }
            }
            _ if self.child.is_some() => GameState::Running,
            _ => GameState::Idle,
        };
        self.last = Some(state);
        if running && state == GameState::Idle {
            GameState::Running
        } else {
            state
        }
    }

    /// Whether the session lives or any game process runs. The session ends on quiet polls of its
    /// own game, which after the window count only the game's clients.
    fn poll_running(&mut self, table: &dyn ProcessTable) -> bool {
        let any_game_process = is_game_running(table);
        let (game, after_window) = (self.game, self.window_seen);
        let follows =
            |name: &str| is_of(name, game) && !(after_window && is_bootstrapper_name(name));
        let ignore_child = after_window && self.child_bootstraps;
        if let Some(child) = self.child.as_mut() {
            let started_process_running = !ignore_child && !child.has_exited();
            let session_process = table
                .processes()
                .map(|all| all.iter().any(|p| follows(&p.name)))
                .unwrap_or(false);
            self.quiet_polls = if started_process_running || session_process {
                0
            } else {
                self.quiet_polls + 1
            };
            if self.quiet_polls >= QUIET_POLLS_TO_END {
                if !after_window && !self.child_bootstraps {
                    self.early_exit = child.exit_code();
                }
                self.child = None;
                self.quiet_polls = 0;
                crate::platform::log::info("Game", "Game session ended");
            }
        }
        self.child.is_some() || any_game_process
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::launch::{
        names::GameProcess,
        spawn::launch,
        testing::{FakeSpawner, FakeTable, sample_plan},
    };
    use std::{
        cell::RefCell,
        io,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    #[test]
    fn session_ends_only_after_three_quiet_polls() {
        let processes = Arc::new(Mutex::new(vec!["genonline_zerohour"]));
        let table = FakeTable(processes.clone());
        let exited = Arc::new(AtomicBool::new(false));
        let spawner = FakeSpawner {
            exited: exited.clone(),
            spawned: RefCell::default(),
            fail: false,
        };
        let mut tracker = SessionTracker::default();
        launch(&sample_plan(), &spawner, &mut tracker).unwrap();
        assert_eq!(spawner.spawned.borrow().len(), 1);
        assert!(tracker.has_session());

        assert!(
            tracker.poll(&table).running(),
            "running while the started process lives"
        );
        // The EAC launcher exits but the game process lives on: still running, counter resets.
        exited.store(true, Ordering::SeqCst);
        for _ in 0..5 {
            assert!(tracker.poll(&table).running());
        }
        assert!(tracker.has_session());
        // The game exits: two quiet polls are not enough.
        processes.lock().unwrap().clear();
        assert!(tracker.poll(&table).running());
        assert!(tracker.poll(&table).running());
        // A game process reappearing (hand-off) resets the counter.
        processes.lock().unwrap().push("genonline_zerohour");
        assert!(tracker.poll(&table).running());
        processes.lock().unwrap().clear();
        assert!(tracker.poll(&table).running());
        assert!(tracker.poll(&table).running());
        assert!(
            !tracker.poll(&table).running(),
            "third quiet poll ends the session"
        );
        assert!(!tracker.has_session());
        assert!(!tracker.poll(&table).running());
    }

    struct ExitedChild(i32);
    impl GameChild for ExitedChild {
        fn has_exited(&mut self) -> bool {
            true
        }
        fn exit_code(&mut self) -> Option<i32> {
            Some(self.0)
        }
    }

    #[test]
    fn a_game_that_ends_before_its_window_leaves_its_exit_code() {
        let table = WindowTable {
            processes: Vec::new(),
            windows: Arc::new(Mutex::new(Vec::new())),
            fail: false,
        };
        let mut tracker = SessionTracker::default();
        tracker.start(Box::new(ExitedChild(-1_073_741_515)), false);
        for _ in 0..QUIET_POLLS_TO_END {
            assert_eq!(tracker.early_exit(), None);
            tracker.poll(&table);
        }
        assert!(!tracker.has_session());
        assert_eq!(tracker.early_exit(), Some(-1_073_741_515));
        // A bootstrapper's code is not the game's.
        tracker.start(Box::new(ExitedChild(7)), true);
        assert_eq!(tracker.early_exit(), None);
        for _ in 0..QUIET_POLLS_TO_END {
            tracker.poll(&table);
        }
        assert_eq!(tracker.early_exit(), None);
    }

    struct WindowTable {
        processes: Vec<&'static str>,
        windows: Arc<Mutex<Vec<&'static str>>>,
        fail: bool,
    }

    impl ProcessTable for WindowTable {
        fn processes(&self) -> io::Result<Vec<GameProcess>> {
            FakeTable(Arc::new(Mutex::new(self.processes.clone()))).processes()
        }

        fn visible_window_pids(&self) -> io::Result<Vec<u32>> {
            if self.fail {
                return Err(io::Error::other("denied"));
            }
            let windows = self.windows.lock().unwrap();
            Ok(self
                .processes
                .iter()
                .enumerate()
                .filter(|(_, name)| windows.contains(name))
                .map(|(i, _)| 100 + i as u32)
                .collect())
        }
    }

    #[test]
    fn a_launch_is_starting_until_a_game_process_shows_a_window() {
        for (bootstrapper, game) in [
            ("eac_launch_genonline", "genonline_zerohour"),
            ("genonline_zerohour_protected", "genonline_zerohour"),
        ] {
            let windows = Arc::new(Mutex::new(Vec::new()));
            let table = WindowTable {
                processes: vec!["explorer", bootstrapper, game],
                windows: windows.clone(),
                fail: false,
            };
            let spawner = FakeSpawner {
                exited: Arc::default(),
                spawned: RefCell::default(),
                fail: false,
            };
            let mut tracker = SessionTracker::default();
            launch(&sample_plan(), &spawner, &mut tracker).unwrap();
            assert!(matches!(tracker.poll(&table), GameState::Starting { .. }));
            // The bootstrapper's own splash is not the game window.
            windows.lock().unwrap().push(bootstrapper);
            let state = tracker.poll(&table);
            assert!(
                matches!(state, GameState::Starting { .. }),
                "{bootstrapper}"
            );
            assert!(state.running());
            windows.lock().unwrap().push(game);
            assert_eq!(tracker.poll(&table), GameState::Running);
            // Once seen, a hidden window (minimized to a dialog, alt-tab) stays running.
            windows.lock().unwrap().clear();
            assert_eq!(tracker.poll(&table), GameState::Running);
        }
        // The plain exe has no bootstrapper: its own window ends the start.
        let table = WindowTable {
            processes: vec!["genonline_generals"],
            windows: Arc::new(Mutex::new(vec!["genonline_generals"])),
            fail: false,
        };
        let mut tracker = SessionTracker::default();
        launch(
            &sample_plan(),
            &FakeSpawner {
                exited: Arc::default(),
                spawned: RefCell::default(),
                fail: false,
            },
            &mut tracker,
        )
        .unwrap();
        assert_eq!(tracker.poll(&table), GameState::Running);
        // Windows that cannot be listed never hold the button in Starting.
        let table = WindowTable {
            processes: vec!["genonline_generals"],
            windows: Arc::default(),
            fail: true,
        };
        let mut tracker = SessionTracker::default();
        launch(
            &sample_plan(),
            &FakeSpawner {
                exited: Arc::default(),
                spawned: RefCell::default(),
                fail: false,
            },
            &mut tracker,
        )
        .unwrap();
        assert_eq!(tracker.poll(&table), GameState::Running);
    }

    /// A Zero Hour session or client is never the Generals game, and the reverse, while the poll
    /// that means any game still sees it.
    #[test]
    fn each_game_sees_only_its_own_session_and_clients() {
        let processes = Arc::new(Mutex::new(vec!["genonline_zerohour", "genonline_zerohour"]));
        let table = FakeTable(processes.clone());
        let mut tracker = SessionTracker::default();
        assert!(tracker.poll(&table).running());
        assert_eq!(
            tracker.state_for(&table, Game::ZeroHour),
            GameState::Running
        );
        assert_eq!(tracker.state_for(&table, Game::Generals), GameState::Idle);

        *processes.lock().unwrap() = vec!["genonline_generals"];
        assert!(tracker.poll(&table).running());
        assert_eq!(
            tracker.state_for(&table, Game::Generals),
            GameState::Running
        );
        assert_eq!(tracker.state_for(&table, Game::ZeroHour), GameState::Idle);

        // A Generals session the launcher started stays with Generals, and a Zero Hour client
        // started outside it neither joins the session nor keeps it alive.
        let exited = Arc::new(AtomicBool::new(false));
        let spawner = FakeSpawner {
            exited: exited.clone(),
            spawned: RefCell::default(),
            fail: false,
        };
        *processes.lock().unwrap() = vec!["genonline_zerohour"];
        launch(&sample_plan(), &spawner, &mut tracker).unwrap();
        tracker.plays(Game::Generals);
        // This table cannot list windows, so the start counts as shown at once.
        assert_eq!(tracker.poll(&table), GameState::Running);
        assert_eq!(
            tracker.state_for(&table, Game::Generals),
            GameState::Running
        );
        assert_eq!(
            tracker.state_for(&table, Game::ZeroHour),
            GameState::Running
        );
        exited.store(true, Ordering::SeqCst);
        for _ in 0..QUIET_POLLS_TO_END {
            tracker.poll(&table);
        }
        assert!(
            !tracker.has_session(),
            "the Zero Hour client is not the session"
        );
        assert!(
            tracker.poll(&table).running(),
            "a client of any game still runs"
        );
        assert_eq!(tracker.state_for(&table, Game::Generals), GameState::Idle);
        assert_eq!(
            tracker.state_for(&table, Game::ZeroHour),
            GameState::Running
        );
    }

    /// A table whose processes and visible windows change between polls.
    struct LiveTable {
        processes: Arc<Mutex<Vec<&'static str>>>,
        windows: Arc<Mutex<Vec<&'static str>>>,
    }

    impl ProcessTable for LiveTable {
        fn processes(&self) -> io::Result<Vec<GameProcess>> {
            FakeTable(self.processes.clone()).processes()
        }

        fn visible_window_pids(&self) -> io::Result<Vec<u32>> {
            let windows = self.windows.lock().unwrap();
            Ok(self
                .processes
                .lock()
                .unwrap()
                .iter()
                .enumerate()
                .filter(|(_, name)| windows.contains(name))
                .map(|(i, _)| 100 + i as u32)
                .collect())
        }
    }

    fn bootstrapper_plan() -> crate::game::launch::LaunchPlan {
        crate::game::launch::LaunchPlan {
            exe_name: "genonline_zerohour_protected.exe".into(),
            easy_anticheat: true,
            ..sample_plan()
        }
    }

    /// The first start under Wine: the Easy Anti-Cheat bootstrapper the launcher started stays
    /// alive after the game closed. Once the game window was seen only the game counts, so the
    /// session ends after the quiet polls and the page returns to Idle.
    #[test]
    fn a_bootstrapper_that_outlives_the_game_does_not_keep_it_running() {
        let processes = Arc::new(Mutex::new(vec![
            "genonline_zerohour_protected",
            "genonline_zerohour",
        ]));
        let windows = Arc::new(Mutex::new(Vec::new()));
        let table = LiveTable {
            processes: processes.clone(),
            windows: windows.clone(),
        };
        let spawner = FakeSpawner {
            exited: Arc::default(),
            spawned: RefCell::default(),
            fail: false,
        };
        let mut tracker = SessionTracker::default();
        launch(&bootstrapper_plan(), &spawner, &mut tracker).unwrap();
        tracker.plays(Game::ZeroHour);
        assert!(matches!(tracker.poll(&table), GameState::Starting { .. }));
        windows.lock().unwrap().push("genonline_zerohour");
        assert_eq!(tracker.poll(&table), GameState::Running);

        // The game exits, its bootstrapper and the started child live on.
        processes
            .lock()
            .unwrap()
            .retain(|name| *name != "genonline_zerohour");
        for _ in 1..QUIET_POLLS_TO_END {
            assert!(tracker.poll(&table).running(), "the quiet polls run first");
        }
        tracker.poll(&table);
        assert!(!tracker.has_session(), "the quiet polls end the session");
        assert_eq!(tracker.state_for(&table, Game::ZeroHour), GameState::Idle);
        // The checks before writing game files still wait for the bootstrapper.
        assert!(tracker.poll(&table).running());
        assert_eq!(tracker.state_for(&table, Game::ZeroHour), GameState::Idle);
    }

    /// Before the game window shows, the bootstrapper is the start itself: alone it keeps the
    /// session Starting, even once the started child exited.
    #[test]
    fn a_bootstrapper_alone_before_the_window_is_starting() {
        let processes = Arc::new(Mutex::new(vec!["genonline_zerohour_protected"]));
        let table = LiveTable {
            processes: processes.clone(),
            windows: Arc::default(),
        };
        let exited = Arc::new(AtomicBool::new(false));
        let spawner = FakeSpawner {
            exited: exited.clone(),
            spawned: RefCell::default(),
            fail: false,
        };
        let mut tracker = SessionTracker::default();
        launch(&bootstrapper_plan(), &spawner, &mut tracker).unwrap();
        tracker.plays(Game::ZeroHour);
        for _ in 0..5 {
            assert!(matches!(tracker.poll(&table), GameState::Starting { .. }));
        }
        exited.store(true, Ordering::SeqCst);
        for _ in 0..5 {
            assert!(matches!(tracker.poll(&table), GameState::Starting { .. }));
            assert!(matches!(
                tracker.state_for(&table, Game::ZeroHour),
                GameState::Starting { .. }
            ));
        }
        assert!(tracker.has_session());
    }

    #[test]
    fn externally_started_game_counts_as_running_without_a_session() {
        let processes = Arc::new(Mutex::new(vec!["genonline_zerohour"]));
        let table = FakeTable(processes.clone());
        let mut tracker = SessionTracker::default();
        assert!(tracker.poll(&table).running());
        processes.lock().unwrap().clear();
        assert!(
            !tracker.poll(&table).running(),
            "no session, so no quiet-poll grace"
        );
    }
}
