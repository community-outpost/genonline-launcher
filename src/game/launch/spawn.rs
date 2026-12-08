//! Starting the game process.

use super::{
    plan::{LaunchError, LaunchPlan},
    session::SessionTracker,
};
use std::io;

pub trait GameChild: Send {
    /// True once the process has exited (or can no longer be queried).
    fn has_exited(&mut self) -> bool;
    /// The exit code once the process has exited.
    fn exit_code(&mut self) -> Option<i32> {
        None
    }
}

pub trait Spawner {
    fn spawn(&self, plan: &LaunchPlan) -> io::Result<Box<dyn GameChild>>;
}

/// Starts the executable directly (no shell) with the game folder as working directory, an
/// argument list and no elevation.
pub struct SystemSpawner;

struct StdChild(std::process::Child);

impl GameChild for StdChild {
    fn has_exited(&mut self) -> bool {
        self.0
            .try_wait()
            .map(|status| status.is_some())
            .unwrap_or(true)
    }

    fn exit_code(&mut self) -> Option<i32> {
        self.0
            .try_wait()
            .ok()
            .flatten()
            .and_then(|status| status.code())
    }
}

impl Spawner for SystemSpawner {
    fn spawn(&self, plan: &LaunchPlan) -> io::Result<Box<dyn GameChild>> {
        use std::process::{Command, Stdio};
        let mut command = Command::new(&plan.exe_path);
        command
            .args(&plan.args)
            .current_dir(&plan.working_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // A compatibility mode of the launcher reaches the game through the environment and stops Easy Anti-Cheat.
        if let Ok(layer) = std::env::var("__COMPAT_LAYER") {
            match crate::game::compat_flags::child_compat_layer(&layer) {
                Some(kept) => command.env("__COMPAT_LAYER", kept),
                None => command.env_remove("__COMPAT_LAYER"),
            };
        }
        let child = command.spawn()?;
        Ok(Box::new(StdChild(child)))
    }
}

pub fn launch(
    plan: &LaunchPlan,
    spawner: &dyn Spawner,
    tracker: &mut SessionTracker,
) -> Result<(), LaunchError> {
    crate::platform::log::info(
        "Game",
        &format!(
            "Launching {}; offline={}, windowed={}",
            plan.exe_name, plan.offline, plan.windowed
        ),
    );
    let child = spawner.spawn(plan).map_err(LaunchError::Spawn)?;
    let stem = std::path::Path::new(&plan.exe_name)
        .file_stem()
        .map(|stem| stem.to_string_lossy());
    tracker.start(
        child,
        stem.is_some_and(|stem| super::names::is_bootstrapper_name(&stem)),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::launch::testing::{FakeSpawner, sample_plan};
    use std::{cell::RefCell, sync::Arc};

    #[test]
    fn failed_spawn_is_reported_and_leaves_no_session() {
        let spawner = FakeSpawner {
            exited: Arc::default(),
            spawned: RefCell::default(),
            fail: true,
        };
        let mut tracker = SessionTracker::default();
        let err = launch(&sample_plan(), &spawner, &mut tracker).unwrap_err();
        assert!(matches!(err, LaunchError::Spawn(_)));
        assert!(!tracker.has_session());
    }
}
