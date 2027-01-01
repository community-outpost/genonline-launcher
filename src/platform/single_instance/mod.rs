//! One owner of an instance name at a time, and how a later start reaches it.
//! `launcher::single_instance` holds the rules.

mod null;

pub use null::NullInstances;

use std::{io, time::Duration};

/// The owner's record, whose creation time tells a live owner from an old record with a reused process id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub pid: u32,
    pub created: u64,
}

impl Owner {
    pub fn format(&self) -> String {
        format!("{} {}", self.pid, self.created)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split_whitespace();
        let pid = parts.next()?.parse().ok().filter(|pid| *pid != 0)?;
        let created = parts.next()?.parse().ok()?;
        parts.next().is_none().then_some(Self { pid, created })
    }
}

/// The claim on an instance name, which lasts until it is dropped or the process ends.
pub trait Held: Send {
    /// Whether a later start asked the owner to show its window since the last call, on a system
    /// where that start cannot bring the window forward itself.
    fn second_start(&self) -> bool {
        false
    }
}

/// The machine side of `launcher::single_instance::start`, which tests fake.
pub trait Instances {
    type Guard;
    /// Waits up to `wait` for the claim, and returns `None` when another process still holds it.
    fn try_claim(&self, wait: Duration) -> io::Result<Option<Self::Guard>>;
    /// Records this process as the owner, on a system where later starts find it by a record.
    fn write_record(&self) {}
    /// The current holder, or `None` while a later start cannot tell how to reach it.
    fn holder(&self) -> Option<Owner>;
    /// Brings a window of `owner` to the front, or asks the owner to show one, and returns `false`
    /// when that cannot be done (yet).
    fn activate(&self, owner: Owner) -> bool;
}
