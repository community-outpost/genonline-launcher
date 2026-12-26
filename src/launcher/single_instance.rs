//! One launcher at a time per data root.
//!
//! A normal launcher start (never the helper, `--replace-launcher` or `--uninstall`) claims a
//! name derived from its data root ([`instance_name`]) through the profile's [`Instances`] port. A
//! second start that finds the claim held brings that launcher's window to the front and exits.
//! On Windows the claim is a named mutex, and the owner records its process id and creation time
//! in `<data root>\run\launcher-instance.txt` ([`AppPaths::instance_record`]), so a second start
//! knows whose window that is.
//!
//! **Hand-offs.** A launcher that starts another normal launcher start (an outside copy starting
//! the installed one, setup's "Open Generals Online") calls
//! [`release`] right before it starts that copy, so the started copy finds the mutex free. As a
//! second safety net, a start that finds the mutex held waits (bounded, [`PATIENCE`] attempts of
//! [`STEP`], 10 s in all) while the holder has no window: an owner that is exiting (it never
//! opened a window, or it closes it) frees the mutex within that time and the waiting start
//! becomes the owner instead of being turned away. A holder that shows a window gets it brought
//! forward at once. The replacing copy (`--replace-launcher`) never claims the mutex, and the
//! launcher it starts waits for the old launcher to exit (`selfupdate::replace`) first.
//!
//! The mutex is owned by the thread that claimed it (the UI thread), and [`release`] must be called
//! from that thread. Windows releases it when the process ends in any case.

pub use crate::platform::single_instance::{Instances, Owner};
use crate::{
    game::paths::AppPaths,
    platform::{
        log,
        profile::{self, Profile},
        single_instance::Held,
    },
};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

const AREA: &str = "Single instance";
/// One wait on the mutex while looking for the holder's window.
pub const STEP: Duration = Duration::from_millis(200);
/// How many [`STEP`]s a start waits for a holder without a window (10 s).
pub const PATIENCE: u32 = 50;

/// The name hashes the lower-cased path with SHA-256 and not `std`'s hasher, so old and new launchers agree on it.
pub fn instance_name(data_root: &Path) -> String {
    let key = data_root.to_string_lossy().to_lowercase();
    let digest = Sha256::digest(key.as_bytes());
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!(r"Local\GeneralsOnline.Launcher.{hex}")
}

/// Canonicalizes the data root without creating it, so a missing root has the key it will have once created.
pub fn data_root_key(paths: &AppPaths) -> PathBuf {
    canonical_without_creating(paths.local_root())
}

fn canonical_without_creating(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(canonical) = fs::canonicalize(existing) {
            return missing
                .iter()
                .rev()
                .fold(canonical, |path, name| path.join(name));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Start<G> {
    First(G),
    /// Another launcher of this data root runs and its window was brought forward.
    Activated,
    /// Another launcher holds the data root and showed no window within the patience.
    Busy,
}

/// Claims the mutex, or else brings the holder's window forward, and waits for a window-less holder, which is usually one that is exiting.
pub fn start<I: Instances>(system: &I, patience: u32) -> io::Result<Start<I::Guard>> {
    if let Some(guard) = system.try_claim(Duration::ZERO)? {
        return Ok(Start::First(guard));
    }
    for _ in 0..patience {
        if let Some(owner) = system.holder()
            && system.activate(owner)
        {
            return Ok(Start::Activated);
        }
        if let Some(guard) = system.try_claim(STEP)? {
            return Ok(Start::First(guard));
        }
    }
    Ok(Start::Busy)
}

/// The claimed mutex of this process, kept until [`release`] or the process ends.
static CLAIMED: Mutex<Option<Claimed>> = Mutex::new(None);

fn locked() -> MutexGuard<'static, Option<Claimed>> {
    CLAIMED.lock().unwrap_or_else(|e| e.into_inner())
}

struct Claimed {
    system: Box<dyn Instances<Guard = Box<dyn Held>> + Send>,
    guard: Option<Box<dyn Held>>,
    /// The record may be written: setup was confirmed ([`record`]).
    recorded: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    Owner,
    /// Another launcher runs, so this start exits.
    Running,
}

/// Claims the data root, and a mutex that cannot be created is logged, since one launcher too many is better than none.
/// The record is written later by [`record`], so until then a second start waits and exits without a window.
pub fn claim(paths: &AppPaths) -> Claim {
    let name = instance_name(&data_root_key(paths));
    let system = profile::Active::instances(name, paths.instance_record());
    match start(&system, PATIENCE) {
        Ok(Start::First(guard)) => {
            *locked() = Some(Claimed {
                system: Box::new(system),
                guard: Some(guard),
                recorded: false,
            });
            Claim::Owner
        }
        Ok(Start::Activated) => {
            log::info(
                AREA,
                "Another launcher runs for this data root: brought it to the front",
            );
            Claim::Running
        }
        Ok(Start::Busy) => {
            log::warning(
                AREA,
                "Another launcher holds this data root and shows no window; not starting a second one",
            );
            Claim::Running
        }
        Err(error) => {
            log::error(AREA, "Could not create the single-instance mutex", &error);
            Claim::Owner
        }
    }
}

/// Writes the owner record once setup was confirmed, so a second start can bring this launcher's window forward.
pub fn record() {
    let mut claimed = locked();
    if let Some(claimed) = claimed.as_mut() {
        claimed.recorded = true;
        if claimed.guard.is_some() {
            claimed.system.write_record();
        }
    }
}

/// Releases the claim before a hand-over, and it must be called from the thread that claimed (see the module docs).
pub fn release() {
    let mut claimed = locked();
    if let Some(claimed) = claimed.as_mut()
        && claimed.guard.take().is_some()
    {
        log::info(AREA, "Released the data root for the next launcher");
    }
}

/// Claims again without waiting after a failed hand-off, and when another start took the data root, this launcher runs anyway.
pub fn reclaim() {
    let mut claimed = locked();
    let Some(claimed) = claimed.as_mut() else {
        return;
    };
    if claimed.guard.is_some() {
        return;
    }
    match claimed.system.try_claim(Duration::ZERO) {
        Ok(Some(guard)) => {
            if claimed.recorded {
                claimed.system.write_record();
            }
            claimed.guard = Some(guard);
        }
        Ok(None) => log::warning(AREA, "Another launcher took the data root meanwhile"),
        Err(error) => log::error(AREA, "Could not claim the data root again", &error),
    }
}

/// The real mutex, for tests that check it excludes a second owner.
#[cfg(windows)]
pub fn try_claim_named(name: &str, wait: Duration) -> io::Result<Option<impl Drop + Send>> {
    profile::Active::instances(name.to_owned(), PathBuf::new()).try_claim(wait)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_root_has_its_later_key_and_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("LocalAppData").join("genonline");
        let before = canonical_without_creating(&root);
        assert!(!root.parent().unwrap().exists(), "nothing is created");
        fs::create_dir_all(&root).unwrap();
        assert_eq!(before, fs::canonicalize(&root).unwrap());
    }
}
