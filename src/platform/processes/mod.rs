//! The processes of the system: which run, waiting for one to end, and ending one.

mod null;

pub use null::NullProcesses;

use std::{io, path::PathBuf, time::Duration};

/// A running process with the file name of its image (`generals.exe`) and, when this process may
/// read it, the full path of the image (the uninstall closes a launcher by its path, not its name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningImage {
    pub pid: u32,
    pub file_name: String,
    pub path: Option<PathBuf>,
}

pub trait Processes: Send + Sync {
    /// Every running process with the full path of its image wherever this process may read it.
    fn running_images(&self) -> io::Result<Vec<RunningImage>>;

    /// Every running process. The path of an image may be left out where reading it costs more
    /// than listing the processes, so the poll that asks every second stays cheap.
    fn running(&self) -> io::Result<Vec<RunningImage>> {
        self.running_images()
    }

    /// The processes that show a visible window.
    fn visible_window_pids(&self) -> io::Result<Vec<u32>> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    /// Waits up to `timeout` for process `pid` to end. A process that is already gone is not an
    /// error.
    fn wait_for_exit(&self, pid: u32, timeout: Duration) -> io::Result<()>;

    /// Ends process `pid` at once, without asking it, and waits up to `timeout` for it to be gone.
    /// A process that is already gone is not an error.
    fn terminate(&self, pid: u32, timeout: Duration) -> io::Result<()>;

    /// A handle that outlives process `pid`, so its exit code can be read after it ends. `None`
    /// where this system cannot keep one.
    fn watch(&self, _pid: u32) -> Option<Box<dyn WatchedProcess>> {
        None
    }
}

/// A process held open so its exit code can be read after it ends.
pub trait WatchedProcess: Send {
    /// `None` while the process runs or when its exit code cannot be read.
    fn exit_code(&mut self) -> Option<i32>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_without_processes_lists_none_and_cannot_wait_or_end_one() {
        let processes = NullProcesses;

        assert_eq!(processes.running().unwrap(), []);
        assert_eq!(processes.running_images().unwrap(), []);
        let waited = processes.wait_for_exit(1, Duration::ZERO).unwrap_err();
        let ended = processes.terminate(1, Duration::ZERO).unwrap_err();

        assert_eq!(waited.kind(), io::ErrorKind::Unsupported);
        assert_eq!(ended.kind(), io::ErrorKind::Unsupported);
    }
}
