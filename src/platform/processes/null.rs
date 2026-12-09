//! No process list, so no game ever counts as running, and no process can be waited for or ended.

use super::{Processes, RunningImage};
use std::{io, time::Duration};

pub struct NullProcesses;

impl Processes for NullProcesses {
    fn running_images(&self) -> io::Result<Vec<RunningImage>> {
        Ok(Vec::new())
    }

    fn wait_for_exit(&self, _pid: u32, _timeout: Duration) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This system cannot wait for a process",
        ))
    }

    fn terminate(&self, _pid: u32, _timeout: Duration) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This system cannot end a process",
        ))
    }
}
