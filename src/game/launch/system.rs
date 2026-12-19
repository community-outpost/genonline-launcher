//! The process table of the system, read through the process port of the platform profile.

use super::{
    names::GameProcess,
    spawn::GameChild,
    table::{ProcessTable, RunningImage},
};
use crate::platform::{
    processes::{Processes, WatchedProcess},
    profile::{self, Profile},
};
use std::{io, time::Duration};

pub struct SystemProcessTable;

impl ProcessTable for SystemProcessTable {
    fn processes(&self) -> io::Result<Vec<GameProcess>> {
        let running = profile::Active::processes().running()?;
        Ok(running
            .into_iter()
            .map(|image| GameProcess {
                name: process_name(&image.file_name).to_owned(),
                pid: image.pid,
            })
            .collect())
    }

    fn visible_window_pids(&self) -> io::Result<Vec<u32>> {
        profile::Active::processes().visible_window_pids()
    }

    fn watch(&self, pid: u32) -> Option<Box<dyn GameChild>> {
        let process = profile::Active::processes().watch(pid)?;
        Some(Box::new(WatchedChild(process)))
    }
}

/// A process the launch did not start, read through the handle the process port keeps.
struct WatchedChild(Box<dyn WatchedProcess>);

impl GameChild for WatchedChild {
    fn has_exited(&mut self) -> bool {
        self.0.exit_code().is_some()
    }

    fn exit_code(&mut self) -> Option<i32> {
        self.0.exit_code()
    }
}

/// The name the game checks compare: the file name of the image without the program suffix of
/// this system, in any case.
fn process_name(file_name: &str) -> &str {
    let suffix = profile::Active::PROGRAM_SUFFIX;
    let Some(stem_end) = file_name.len().checked_sub(suffix.len()) else {
        return file_name;
    };
    let has_suffix =
        file_name.is_char_boundary(stem_end) && file_name[stem_end..].eq_ignore_ascii_case(suffix);
    if !has_suffix {
        return file_name;
    }
    &file_name[..stem_end]
}

/// Every running process with its image path where it can be read.
pub fn running_images() -> io::Result<Vec<RunningImage>> {
    profile::Active::processes().running_images()
}

/// A process that is already gone is not an error.
pub fn wait_for_exit(pid: u32, timeout: Duration) -> io::Result<()> {
    profile::Active::processes().wait_for_exit(pid, timeout)
}

/// Ends the process at once and waits up to `timeout` for it to be gone. A process that is
/// already gone is not an error.
pub fn terminate(pid: u32, timeout: Duration) -> io::Result<()> {
    profile::Active::processes().terminate(pid, timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_is_named_without_the_program_suffix_of_this_system() {
        let suffix = profile::Active::PROGRAM_SUFFIX;
        let file_name = format!("genonline_zerohour{}", suffix.to_ascii_uppercase());

        assert_eq!(process_name(&file_name), "genonline_zerohour");
    }

    #[test]
    fn a_file_name_with_another_ending_keeps_it() {
        assert_eq!(process_name("game.dat"), "game.dat");
        assert_eq!(process_name("x"), "x");
    }

    #[test]
    fn the_system_table_lists_this_test_process_where_the_system_lists_processes() {
        let me = std::process::id();
        let listed = profile::Active::processes().running().unwrap();
        let named = SystemProcessTable.processes().unwrap();

        let in_table = named.iter().any(|process| process.pid == me);
        let in_system = listed.iter().any(|image| image.pid == me);

        assert!(in_system, "the platform lists this process");
        assert!(in_table, "the table lists what the platform lists");
    }
}
