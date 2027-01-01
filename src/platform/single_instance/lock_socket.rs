//! A lock file and a socket in the user's runtime folder. The lock is the claim, which the kernel
//! frees when the process ends, and a connection to the socket tells the owner that a later start
//! wants its window.

use crate::platform::single_instance::{Held, Instances, Owner};
use std::{
    fs::{self, File, TryLockError},
    io,
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    thread,
    time::Duration,
};

pub struct LockSocketInstances {
    runtime_dir: Option<PathBuf>,
    name: String,
}

impl LockSocketInstances {
    pub fn new(runtime_dir: Option<PathBuf>, name: String) -> Self {
        Self { runtime_dir, name }
    }

    /// The lock file or the socket of the name.
    fn file(&self, extension: &str) -> io::Result<PathBuf> {
        let dir = self
            .runtime_dir
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set"))?;
        // `Local\` names a Windows mutex namespace.
        let name = self.name.trim_start_matches(r"Local\");
        Ok(dir.join(format!("{name}.{extension}")))
    }
}

struct LockedSocket {
    listener: UnixListener,
    /// Declared last, so unlocked after the socket is closed: no start reaches an owner that has
    /// given the claim up.
    _lock: File,
}

impl Held for LockedSocket {
    fn second_start(&self) -> bool {
        // Every waiting connection is taken, so starts that came together count once.
        let mut started = false;
        while self.listener.accept().is_ok() {
            started = true;
        }
        started
    }
}

impl Instances for LockSocketInstances {
    type Guard = Box<dyn Held>;

    fn try_claim(&self, wait: Duration) -> io::Result<Option<Box<dyn Held>>> {
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.file("lock")?)?;
        // A file lock has no wait with a time limit, so it is asked once, after `wait`.
        thread::sleep(wait);
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let socket = self.file("sock")?;
        // An owner that ended leaves its socket behind, and only the holder of the lock removes it.
        match fs::remove_file(&socket) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(socket)?;
        listener.set_nonblocking(true)?;
        Ok(Some(Box::new(LockedSocket {
            listener,
            _lock: lock,
        })))
    }

    /// The socket reaches the owner, so there is no record to read and no process to name.
    fn holder(&self) -> Option<Owner> {
        Some(Owner { pid: 0, created: 0 })
    }

    /// The connection is the message.
    fn activate(&self, _owner: Owner) -> bool {
        self.file("sock").and_then(UnixStream::connect).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_start_is_refused_and_reaches_the_owner_until_the_claim_is_dropped() {
        let runtime_dir = tempfile::tempdir().unwrap();
        let instances = || {
            let name = r"Local\Test".to_owned();
            LockSocketInstances::new(Some(runtime_dir.path().to_owned()), name)
        };
        let (first, second) = (instances(), instances());
        let owner = first.try_claim(Duration::ZERO).unwrap().expect("free");
        assert!(
            second.try_claim(Duration::ZERO).unwrap().is_none(),
            "second claim is refused"
        );
        assert!(!owner.second_start(), "nothing has started yet");
        assert!(second.activate(second.holder().unwrap()));
        assert!(owner.second_start(), "the second start reached the owner");
        assert!(!owner.second_start(), "it is reported once");
        drop(owner);
        assert!(second.try_claim(Duration::ZERO).unwrap().is_some());
    }
}
