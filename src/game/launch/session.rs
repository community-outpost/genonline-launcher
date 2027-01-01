//! Tracking the started game across the Easy Anti-Cheat hand-off.

use super::{
    names::{GameProcess, is_bootstrapper_name, is_game_process_name},
    relaunch::RELAUNCH_EXIT_CODE,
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
    /// Game processes of this session, held open so their exit codes can be logged.
    watched: Vec<(GameProcess, Box<dyn GameChild>)>,
    seen_pids: std::collections::HashSet<u32>,
    /// The started client accepts a relaunch request ([`RELAUNCH_EXIT_CODE`]).
    relaunches: bool,
    /// The exit code of the last process of this session's game that ended, not a bootstrapper.
    game_exit: Option<i32>,
    relaunch_requested: bool,
}

/// The log line for a game process that ended: the code tells a clean exit (0), a crash (an
/// NTSTATUS such as 0xC0000005) and a process ended by another program apart.
pub fn describe_exit(process: &GameProcess, code: Option<i32>) -> String {
    match code {
        Some(code) => format!(
            "{} ({}) exited with code 0x{:08X}",
            process.name, process.pid, code as u32
        ),
        None => format!(
            "{} ({}) exited, exit code unavailable",
            process.name, process.pid
        ),
    }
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
        self.watched.clear();
        self.seen_pids.clear();
        self.relaunches = false;
        self.game_exit = None;
        self.relaunch_requested = false;
    }

    /// Lets the started session ask for a relaunch: its client was told it may.
    pub fn allow_relaunch(&mut self, allowed: bool) {
        self.relaunches = allowed;
    }

    /// True once after a session that allowed it ended with its game exiting with
    /// [`RELAUNCH_EXIT_CODE`].
    pub fn take_relaunch_request(&mut self) -> bool {
        std::mem::take(&mut self.relaunch_requested)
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
        if self.child.is_some() {
            self.watch_exits(table);
        }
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
                // A plain client is the started child, which may have ended before a poll saw it.
                let game_exit = match self.game_exit {
                    Some(code) => Some(code),
                    None if !self.child_bootstraps => child.exit_code(),
                    None => None,
                };
                self.relaunch_requested = self.relaunches && game_exit == Some(RELAUNCH_EXIT_CODE);
                self.child = None;
                self.quiet_polls = 0;
                crate::platform::log::info("Game", "Game session ended");
                if self.relaunch_requested {
                    crate::platform::log::info("Game", "The game asked to be started again");
                }
            }
        }
        self.child.is_some() || any_game_process
    }

    /// Starts watching game processes new to this session and logs the exit code of each one
    /// that ended since the last poll.
    fn watch_exits(&mut self, table: &dyn ProcessTable) {
        let game = self.game;
        for process in table.processes().unwrap_or_default() {
            if is_game_process_name(&process.name)
                && self.seen_pids.insert(process.pid)
                && let Some(handle) = table.watch(process.pid)
            {
                self.watched.push((process, handle));
            }
        }
        self.watched.retain_mut(|(process, handle)| {
            if !handle.has_exited() {
                return true;
            }
            let code = handle.exit_code();
            if is_of(&process.name, game) && !is_bootstrapper_name(&process.name) {
                self.game_exit = code;
            }
            let line = describe_exit(process, code);
            if code == Some(0) {
                crate::platform::log::info("Game", &line);
            } else {
                crate::platform::log::warning("Game", &line);
            }
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::launch::{
        names::GameProcess,
        spawn::launch,
        testing::{FakeChild, FakeSpawner, FakeTable, sample_plan},
    };
    use std::{
        cell::RefCell,
        io,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    /// A table whose processes can be watched: records each pid opened and ends every watched
    /// process when `ended` is set.
    struct WatchingTable {
        names: Arc<Mutex<Vec<&'static str>>>,
        opened: Arc<Mutex<Vec<u32>>>,
        ended: Arc<AtomicBool>,
    }

    impl ProcessTable for WatchingTable {
        fn processes(&self) -> io::Result<Vec<GameProcess>> {
            FakeTable(self.names.clone()).processes()
        }

        fn watch(&self, pid: u32) -> Option<Box<dyn GameChild>> {
            self.opened.lock().unwrap().push(pid);
            Some(Box::new(FakeChild(self.ended.clone())))
        }
    }

    #[test]
    fn each_game_process_of_a_session_is_watched_once() {
        let names = Arc::new(Mutex::new(vec!["genonline_zerohour_protected", "explorer"]));
        let opened = Arc::new(Mutex::new(Vec::new()));
        let table = WatchingTable {
            names: names.clone(),
            opened: opened.clone(),
            ended: Arc::default(),
        };
        let mut tracker = SessionTracker::default();
        // Without a session nothing is watched.
        tracker.poll(&table);
        assert!(opened.lock().unwrap().is_empty());

        tracker.start(Box::new(FakeChild(Arc::default())), true);
        tracker.poll(&table);
        tracker.poll(&table);
        assert_eq!(
            *opened.lock().unwrap(),
            vec![100],
            "only the game process, only once"
        );
        // The hand-off: the game appears and is watched as well.
        names.lock().unwrap().push("genonline_zerohour");
        tracker.poll(&table);
        assert_eq!(*opened.lock().unwrap(), vec![100, 102]);
    }

    #[test]
    fn exit_lines_show_the_code_in_hex() {
        let game = GameProcess {
            name: "genonline_zerohour".into(),
            pid: 42,
        };
        assert_eq!(
            describe_exit(&game, Some(0xC000_0005_u32 as i32)),
            "genonline_zerohour (42) exited with code 0xC0000005"
        );
        assert_eq!(
            describe_exit(&game, None),
            "genonline_zerohour (42) exited, exit code unavailable"
        );
    }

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
            // The legacy player starts an old client, whose window is the game's.
            ("legacy_player", "GeneralsOnlineZH_60"),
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

    /// A watched process that ends with the code its table gives its name once `ended` is set.
    struct CodeChild {
        ended: Arc<AtomicBool>,
        code: i32,
    }

    impl GameChild for CodeChild {
        fn has_exited(&mut self) -> bool {
            self.ended.load(Ordering::SeqCst)
        }
        fn exit_code(&mut self) -> Option<i32> {
            self.has_exited().then_some(self.code)
        }
    }

    /// A table of a protected session: the bootstrapper and the game, each ending with its own
    /// code once `ended` is set, after which neither is listed.
    struct ExitingTable {
        codes: Vec<(&'static str, i32)>,
        ended: Arc<AtomicBool>,
    }

    impl ProcessTable for ExitingTable {
        fn processes(&self) -> io::Result<Vec<GameProcess>> {
            let names = if self.ended.load(Ordering::SeqCst) {
                Vec::new()
            } else {
                self.codes.iter().map(|(name, _)| *name).collect()
            };
            FakeTable(Arc::new(Mutex::new(names))).processes()
        }

        fn watch(&self, pid: u32) -> Option<Box<dyn GameChild>> {
            let (_, code) = self.codes[(pid - 100) as usize];
            Some(Box::new(CodeChild {
                ended: self.ended.clone(),
                code,
            }))
        }
    }

    /// Runs a protected session whose bootstrapper and game end with these codes and returns
    /// whether the launcher was asked to start it again.
    fn protected_session_asks(bootstrapper: i32, game: i32, allowed: bool) -> bool {
        let ended = Arc::new(AtomicBool::new(false));
        let table = ExitingTable {
            codes: vec![
                ("genonline_zerohour_protected", bootstrapper),
                ("genonline_zerohour", game),
            ],
            ended: ended.clone(),
        };
        let mut tracker = SessionTracker::default();
        tracker.start(Box::new(FakeChild(ended.clone())), true);
        tracker.allow_relaunch(allowed);
        tracker.plays(Game::ZeroHour);
        tracker.poll(&table);
        ended.store(true, Ordering::SeqCst);
        for _ in 0..QUIET_POLLS_TO_END {
            assert!(
                !tracker.take_relaunch_request(),
                "only once the session ends"
            );
            tracker.poll(&table);
        }
        assert!(!tracker.has_session());
        let asked = tracker.take_relaunch_request();
        assert!(!tracker.take_relaunch_request(), "a request is taken once");
        asked
    }

    #[test]
    fn a_game_that_exits_with_the_relaunch_code_asks_for_a_relaunch() {
        assert!(protected_session_asks(0, RELAUNCH_EXIT_CODE, true));
    }

    #[test]
    fn a_clean_exit_or_a_crash_does_not_ask_for_a_relaunch() {
        assert!(!protected_session_asks(0, 0, true));
        assert!(!protected_session_asks(0, 0xC000_0005_u32 as i32, true));
        // The bootstrapper's code is Epic's own, not the game's request.
        assert!(!protected_session_asks(RELAUNCH_EXIT_CODE, 0, true));
    }

    #[test]
    fn a_session_that_was_not_offered_a_relaunch_is_not_started_again() {
        assert!(!protected_session_asks(0, RELAUNCH_EXIT_CODE, false));
    }

    #[test]
    fn a_plain_client_that_ended_unseen_asks_through_its_own_exit_code() {
        let table = FakeTable(Arc::default());
        let mut tracker = SessionTracker::default();
        tracker.start(Box::new(ExitedChild(RELAUNCH_EXIT_CODE)), false);
        tracker.allow_relaunch(true);
        for _ in 0..QUIET_POLLS_TO_END {
            tracker.poll(&table);
        }
        assert!(tracker.take_relaunch_request());
        // A new session forgets a request nobody took.
        tracker.start(Box::new(ExitedChild(RELAUNCH_EXIT_CODE)), false);
        tracker.allow_relaunch(true);
        for _ in 0..QUIET_POLLS_TO_END {
            tracker.poll(&table);
        }
        tracker.start(Box::new(FakeChild(Arc::default())), false);
        assert!(!tracker.take_relaunch_request());
    }
}
