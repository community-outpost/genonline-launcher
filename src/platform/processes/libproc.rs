//! Processes through libproc and kqueue: `proc_listallpids` lists them and `proc_pidpath` names
//! their images, a kqueue reports the exit of one, and `SIGKILL` ends one.

use crate::platform::processes::{Processes, RunningImage};
use libc::{c_char, c_int, pid_t};
use std::{
    ffi::OsStr,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
    ptr,
    time::{Duration, Instant},
};

/// Room in the pid buffer for the processes that start between counting and listing them.
const SPARE_PIDS: usize = 64;

pub struct LibprocProcesses;

impl Processes for LibprocProcesses {
    fn running_images(&self) -> io::Result<Vec<RunningImage>> {
        Ok(all_pids()?.into_iter().filter_map(running_image).collect())
    }

    fn wait_for_exit(&self, pid: u32, timeout: Duration) -> io::Result<()> {
        let Some(watch) = ExitWatch::new(process_id(pid)?)? else {
            return Ok(());
        };
        watch.wait(pid, timeout)
    }

    fn terminate(&self, pid: u32, timeout: Duration) -> io::Result<()> {
        let id = process_id(pid)?;
        // The watch starts before the signal, so the exit it causes cannot be missed.
        let Some(watch) = ExitWatch::new(id)? else {
            return Ok(());
        };
        // SAFETY: `id` is a single process above 0, never a process group.
        if unsafe { libc::kill(id, libc::SIGKILL) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        watch.wait(pid, timeout)
    }
}

/// `pid` as the system takes it. Zero and the negative ids name process groups for `kill`, so
/// they are refused.
fn process_id(pid: u32) -> io::Result<pid_t> {
    pid_t::try_from(pid)
        .ok()
        .filter(|&id| id > 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("no process {pid}")))
}

fn all_pids() -> io::Result<Vec<pid_t>> {
    // SAFETY: a null buffer asks only for the number of processes.
    let count = unsafe { libc::proc_listallpids(ptr::null_mut(), 0) };
    if count <= 0 {
        return Err(io::Error::last_os_error());
    }
    let mut pids: Vec<pid_t> = vec![0; count as usize + SPARE_PIDS];
    let bytes = c_int::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or(c_int::MAX);
    // SAFETY: the buffer holds `bytes` bytes, and the call writes at most that many.
    let listed = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if listed < 0 {
        return Err(io::Error::last_os_error());
    }
    pids.truncate(listed as usize);
    Ok(pids)
}

/// A process that runs, with the file name of its image. A zombie has ended and is not listed.
fn running_image(pid: pid_t) -> Option<RunningImage> {
    let info = bsd_info(pid);
    if info.is_some_and(|info| info.pbi_status == libc::SZOMB) {
        return None;
    }
    let path = image_path(pid);
    let file_name = path
        .as_deref()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .or_else(|| info.map(|info| c_text(&info.pbi_name)))?;
    Some(RunningImage {
        pid: pid as u32,
        file_name,
        path,
    })
}

fn bsd_info(pid: pid_t) -> Option<libc::proc_bsdinfo> {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as c_int;
    // SAFETY: `proc_bsdinfo` is plain integers and characters, so all zeros is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is one `proc_bsdinfo`, the size the call is given.
    let written =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (written == size).then_some(info)
}

fn image_path(pid: pid_t) -> Option<PathBuf> {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer holds the size the call is given.
    let written =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    let written = usize::try_from(written)
        .ok()
        .filter(|&written| written > 0)?;
    Some(PathBuf::from(OsStr::from_bytes(&buffer[..written])))
}

/// The text of a C string field, up to its first NUL.
fn c_text(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .map(|&c| c as u8)
        .take_while(|&byte| byte != 0)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A kqueue that reports the exit of one process.
struct ExitWatch {
    queue: OwnedFd,
}

impl ExitWatch {
    /// `None` when the process is already gone.
    fn new(pid: pid_t) -> io::Result<Option<Self>> {
        // SAFETY: a plain call whose result is checked.
        let raw = unsafe { libc::kqueue() };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a new descriptor that nothing else owns.
        let queue = unsafe { OwnedFd::from_raw_fd(raw) };
        // SAFETY: `kevent` is plain integers and a pointer, so all zeros is a valid value.
        let mut change: libc::kevent = unsafe { std::mem::zeroed() };
        change.ident = pid as libc::uintptr_t;
        change.filter = libc::EVFILT_PROC;
        change.flags = libc::EV_ADD | libc::EV_ONESHOT;
        change.fflags = libc::NOTE_EXIT;
        let queue_fd = queue.as_raw_fd();
        // SAFETY: one change is passed and no event is asked for.
        let added = unsafe { libc::kevent(queue_fd, &change, 1, ptr::null_mut(), 0, ptr::null()) };
        if added == 0 {
            return Ok(Some(Self { queue }));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(None);
        }
        Err(error)
    }

    /// Waits up to `timeout`, where a timeout past any clock waits for ever.
    fn wait(&self, pid: u32, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now().checked_add(timeout);
        let queue_fd = self.queue.as_raw_fd();
        loop {
            let left = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            let limit = left.map(|left| libc::timespec {
                tv_sec: left.as_secs().try_into().unwrap_or(libc::time_t::MAX),
                tv_nsec: left.subsec_nanos().into(),
            });
            // SAFETY: `kevent` is plain integers and a pointer, so all zeros is a valid value.
            let mut event: libc::kevent = unsafe { std::mem::zeroed() };
            let limit_ptr = limit.as_ref().map_or(ptr::null(), ptr::from_ref);
            // SAFETY: no change is passed, and room for one event is given.
            let got = unsafe { libc::kevent(queue_fd, ptr::null(), 0, &mut event, 1, limit_ptr) };
            if got > 0 {
                return Ok(());
            }
            if got == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("process {pid} did not exit"),
                ));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};

    fn sleeper() -> Child {
        Command::new("/bin/sleep").arg("30").spawn().unwrap()
    }

    #[test]
    fn running_images_include_this_process_with_its_path() {
        let own = LibprocProcesses
            .running_images()
            .unwrap()
            .into_iter()
            .find(|image| image.pid == std::process::id())
            .unwrap();

        assert_eq!(
            own.path.unwrap().canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
    }

    #[test]
    fn a_running_process_is_listed_by_the_file_name_of_its_image() {
        let mut child = sleeper();

        let listed = LibprocProcesses.running().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();

        let found = listed.iter().find(|image| image.pid == child.id()).unwrap();
        assert_eq!(found.file_name, "sleep");
    }

    #[test]
    fn a_process_that_ended_is_not_listed_before_it_is_reaped() {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        LibprocProcesses
            .wait_for_exit(child.id(), Duration::from_secs(10))
            .unwrap();

        let listed = LibprocProcesses.running().unwrap();
        child.wait().unwrap();

        assert!(listed.iter().all(|image| image.pid != child.id()));
    }

    #[test]
    fn a_running_process_outlasts_a_short_wait_and_ends_when_terminated() {
        let mut child = sleeper();

        let waited = LibprocProcesses.wait_for_exit(child.id(), Duration::from_millis(50));
        let ended = LibprocProcesses.terminate(child.id(), Duration::from_secs(10));
        let status = child.wait().unwrap();

        assert_eq!(waited.unwrap_err().kind(), io::ErrorKind::TimedOut);
        ended.unwrap();
        assert!(!status.success());
    }

    /// Only a wait: the id of a reaped process may already name another one, which must not be
    /// ended.
    #[test]
    fn a_process_that_is_gone_is_already_waited_for() {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        child.wait().unwrap();

        LibprocProcesses
            .wait_for_exit(child.id(), Duration::ZERO)
            .unwrap();
    }

    #[test]
    fn the_ids_of_process_groups_are_refused() {
        let error = LibprocProcesses.terminate(0, Duration::ZERO).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(process_id(u32::MAX).is_err());
    }
}
