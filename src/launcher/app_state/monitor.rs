use crate::game::{
    detect::Game,
    launch::{self, LaunchError, LaunchPlan, ProcessTable, SessionTracker, Spawner},
};
use std::sync::{Arc, Mutex};

/// The UI thread starts the game and a 1 s polling thread polls it, so both share this monitor.
pub struct GameMonitor {
    tracker: Mutex<SessionTracker>,
    table: Arc<dyn ProcessTable>,
}

impl GameMonitor {
    pub fn new(table: Arc<dyn ProcessTable>) -> Self {
        Self {
            tracker: Mutex::new(SessionTracker::default()),
            table,
        }
    }

    /// One poll: idle, starting (no game window yet) or running.
    pub fn poll(&self) -> launch::GameState {
        self.lock().poll(self.table.as_ref())
    }

    /// One poll: the state of every game, then the state of `game` alone (the same when `None`).
    pub fn poll_for(&self, game: Option<Game>) -> (launch::GameState, launch::GameState) {
        self.poll_for_in(self.table.as_ref(), game)
    }

    /// [`Self::poll_for`] on `table`, a [`launch::Snapshot`] of this monitor's table that the
    /// caller asks more questions of.
    pub fn poll_for_in(
        &self,
        table: &dyn ProcessTable,
        game: Option<Game>,
    ) -> (launch::GameState, launch::GameState) {
        let mut tracker = self.lock();
        let any = tracker.poll(table);
        let one = game.map_or(any, |game| tracker.state_for(table, game));
        (any, one)
    }

    /// Starts `plan`, a session of `game`.
    /// The exit code of the last game that ended before its window showed.
    pub fn early_exit(&self) -> Option<i32> {
        self.lock().early_exit()
    }

    /// True once after the last session's game asked to be started again.
    pub fn take_relaunch_request(&self) -> bool {
        self.lock().take_relaunch_request()
    }

    pub fn launch(
        &self,
        plan: &LaunchPlan,
        spawner: &dyn Spawner,
        game: Game,
    ) -> Result<(), LaunchError> {
        let mut tracker = self.lock();
        launch::launch(plan, spawner, &mut tracker)?;
        tracker.plays(game);
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SessionTracker> {
        self.tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        game::{
            detect::Game,
            launch::{GameChild, GameProcess, LaunchPlan, ProcessTable, Spawner},
            paths::AppPaths,
        },
        launcher::app_state::{GameMonitor, LauncherState, test_support::game},
    };
    use std::{
        fs, io,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    struct NoProcesses;

    impl ProcessTable for NoProcesses {
        fn processes(&self) -> io::Result<Vec<GameProcess>> {
            Ok(Vec::new())
        }
    }

    struct Exited(Arc<AtomicBool>);

    impl GameChild for Exited {
        fn has_exited(&mut self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct RecordingSpawner(Arc<AtomicBool>, std::cell::RefCell<Vec<LaunchPlan>>);

    impl Spawner for RecordingSpawner {
        fn spawn(&self, plan: &LaunchPlan) -> io::Result<Box<dyn GameChild>> {
            self.1.borrow_mut().push(plan.clone());
            Ok(Box::new(Exited(self.0.clone())))
        }
    }

    #[test]
    fn play_launches_through_the_spawner_and_the_monitor_tracks_it() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let client = paths.local_root().join("zerohour").join("live");
        fs::create_dir_all(&client).unwrap();
        fs::write(client.join(Game::ZeroHour.client_exe()), "inert").unwrap();
        let state = LauncherState::load(&paths, game.path().to_path_buf(), &[]);
        let plan = state
            .plan_route(&paths, &["-quickstart".into()], false, true)
            .unwrap();
        assert_eq!(plan.exe_name, Game::ZeroHour.client_exe());
        assert_eq!(plan.working_dir, game.path());
        assert_eq!(plan.args[0], "-quickstart");

        let exited = Arc::new(AtomicBool::new(false));
        let spawner = RecordingSpawner(exited.clone(), Default::default());
        let monitor = GameMonitor::new(Arc::new(NoProcesses));
        assert!(!monitor.poll().running());
        monitor
            .launch(&plan, &spawner, crate::game::detect::Game::ZeroHour)
            .unwrap();
        assert_eq!(spawner.1.borrow().len(), 1);
        assert!(monitor.poll().running());
        let (_, generals) = monitor.poll_for(Some(crate::game::detect::Game::Generals));
        assert!(!generals.running(), "a Zero Hour session is not Generals");
        exited.store(true, Ordering::SeqCst);
        assert!(monitor.poll().running());
        assert!(monitor.poll().running());
        assert!(
            !monitor.poll().running(),
            "three quiet polls end the session"
        );
    }
}
