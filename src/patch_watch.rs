//! Community Patch file watcher (porting spec 6.1, `EnsureCommunityPatchWatcher` /
//! `CommunityPatchFileChanged` in `LauncherPage.xaml.cs`).
//!
//! The C# page watches the patch file by name in the nearest existing ancestor folder (recursive
//! when the folder of the file does not exist yet), invalidates the version cache on every event
//! and recomputes the indicator 650 ms after the *last* event (each event cancels the previous
//! wait). Here the `notify` crate delivers the events to a small thread that owns the
//! [`Debouncer`]; the owner gets two callbacks: one per event (to invalidate caches) and one
//! when the file has been quiet for the debounce time (to re-run the detection).

use crate::log;
use notify::{EventKind, RecursiveMode, Watcher};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};

/// `Task.Delay(TimeSpan.FromMilliseconds(650))`.
pub const DEBOUNCE: Duration = Duration::from_millis(650);

/// Trailing-edge debounce: [`Debouncer::fire`] is true once, `delay` after the last event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Debouncer {
    delay: Duration,
    last_event: Option<Instant>,
}

impl Debouncer {
    pub fn new(delay: Duration) -> Self {
        Self {
            delay,
            last_event: None,
        }
    }

    /// An event arrived: the wait starts over (`_communityPatchRefreshCts?.Cancel()`).
    pub fn event(&mut self, now: Instant) {
        self.last_event = Some(now);
    }

    /// How long until the pending event settles; `None` when nothing is pending.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        let last = self.last_event?;
        Some(
            self.delay
                .saturating_sub(now.saturating_duration_since(last)),
        )
    }

    /// True once when the pending event has settled; the pending state is cleared.
    pub fn fire(&mut self, now: Instant) -> bool {
        if self.remaining(now) == Some(Duration::ZERO) {
            self.last_event = None;
            true
        } else {
            false
        }
    }
}

/// The folder to watch and whether the watch must be recursive: the file's own folder when it
/// exists, else the nearest existing ancestor (recursive, so the folder appearing later is seen).
pub fn watch_root(patch_file: &Path) -> Option<(PathBuf, bool)> {
    let parent = patch_file.parent()?;
    let mut root = parent;
    while !root.is_dir() {
        root = root.parent()?;
    }
    Some((root.to_path_buf(), root != parent))
}

/// A creation, change, deletion or rename of a path whose file name is the patch file's
/// (`Changed`, `Created`, `Deleted`, `Renamed` with a name filter); reads do not count.
pub fn is_patch_event(kind: &EventKind, paths: &[PathBuf], file_name: &OsStr) -> bool {
    !matches!(kind, EventKind::Access(_))
        && paths.iter().any(|path| {
            path.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(file_name))
        })
}

/// A running watch. Dropping it stops the watcher and its thread.
pub struct PatchWatcher {
    root: PathBuf,
    recursive: bool,
    _watcher: notify::RecommendedWatcher,
}

impl PatchWatcher {
    /// Watches `patch_file`. `on_event` runs on the watcher thread for every matching event
    /// (cheap work only); `on_settled` runs there once the file was quiet for [`DEBOUNCE`].
    pub fn start(
        patch_file: &Path,
        on_event: impl Fn() + Send + 'static,
        on_settled: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let file_name = patch_file
            .file_name()
            .ok_or("the patch file has no name")?
            .to_owned();
        let (root, recursive) =
            watch_root(patch_file).ok_or("no existing folder to watch above the patch file")?;
        let (sender, receiver) = mpsc::channel::<()>();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event
                    && is_patch_event(&event.kind, &event.paths, &file_name)
                {
                    let _ = sender.send(());
                }
            })
            .map_err(|e| e.to_string())?;
        watcher
            .watch(
                &root,
                if recursive {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                },
            )
            .map_err(|e| e.to_string())?;
        std::thread::Builder::new()
            .name("patch-watch".into())
            .spawn(move || {
                let mut debouncer = Debouncer::new(DEBOUNCE);
                loop {
                    let message = match debouncer.remaining(Instant::now()) {
                        Some(remaining) => receiver.recv_timeout(remaining),
                        None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    };
                    match message {
                        Ok(()) => {
                            on_event();
                            debouncer.event(Instant::now());
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            if debouncer.fire(Instant::now()) {
                                on_settled();
                            }
                        }
                        // The watcher (and its sender) was dropped.
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        log::info(
            "Community patch",
            &format!(
                "Watching {} for {} (debounce {} ms{})",
                root.display(),
                patch_file.file_name().unwrap_or_default().to_string_lossy(),
                DEBOUNCE.as_millis(),
                if recursive { ", recursive" } else { "" }
            ),
        );
        Ok(Self {
            root,
            recursive,
            _watcher: watcher,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_recursive(&self) -> bool {
        self.recursive
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, CreateKind, ModifyKind, RemoveKind, RenameMode};
    use std::{
        fs,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[test]
    fn debounce_waits_650_ms_after_the_last_event() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut debouncer = Debouncer::new(DEBOUNCE);
        // Nothing pending: nothing to wait for, nothing fires.
        assert_eq!(debouncer.remaining(at(0)), None);
        assert!(!debouncer.fire(at(5_000)));

        debouncer.event(at(100));
        assert_eq!(
            debouncer.remaining(at(100)),
            Some(Duration::from_millis(650))
        );
        assert!(!debouncer.fire(at(749)));
        // A second event restarts the wait (the previous refresh is cancelled).
        debouncer.event(at(700));
        assert_eq!(
            debouncer.remaining(at(800)),
            Some(Duration::from_millis(550))
        );
        assert!(!debouncer.fire(at(1_349)));
        assert!(debouncer.fire(at(1_350)));
        // It fires once; the next event starts a new cycle.
        assert!(!debouncer.fire(at(2_000)));
        assert_eq!(debouncer.remaining(at(2_000)), None);
        debouncer.event(at(2_000));
        assert!(debouncer.fire(at(2_650)));
    }

    #[test]
    fn a_burst_of_events_settles_once() {
        let t0 = Instant::now();
        let mut debouncer = Debouncer::new(DEBOUNCE);
        let mut fired = 0;
        // Ten events 100 ms apart, ticks every 50 ms for three seconds.
        for tick in 0..60u64 {
            let now = t0 + Duration::from_millis(tick * 50);
            if tick % 2 == 0 && tick < 20 {
                debouncer.event(now);
            }
            if debouncer.fire(now) {
                fired += 1;
            }
        }
        assert_eq!(fired, 1);
    }

    #[test]
    fn watches_the_own_folder_or_the_nearest_existing_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Data");
        let file = data.join("500_900_CommunityPatch_CoreINI.big");
        // The folder is missing: its existing ancestor is watched recursively.
        assert_eq!(watch_root(&file), Some((dir.path().to_path_buf(), true)));
        let deeper = dir.path().join("A").join("B").join("patch.big");
        assert_eq!(watch_root(&deeper), Some((dir.path().to_path_buf(), true)));
        // The folder exists: only that folder.
        fs::create_dir(&data).unwrap();
        assert_eq!(watch_root(&file), Some((data.clone(), false)));
    }

    #[test]
    fn only_changes_to_the_patch_file_name_count() {
        let name = OsStr::new("500_900_CommunityPatch_CoreINI.big");
        let hit = vec![PathBuf::from(
            r"C:\Docs\GeneralsOnlineGameData\500_900_COMMUNITYPATCH_COREINI.BIG",
        )];
        let miss = vec![PathBuf::from(r"C:\Docs\GeneralsOnlineGameData\Other.big")];
        assert!(is_patch_event(
            &EventKind::Create(CreateKind::File),
            &hit,
            name
        ));
        assert!(is_patch_event(
            &EventKind::Modify(ModifyKind::Any),
            &hit,
            name
        ));
        assert!(is_patch_event(
            &EventKind::Remove(RemoveKind::File),
            &hit,
            name
        ));
        assert!(!is_patch_event(
            &EventKind::Modify(ModifyKind::Any),
            &miss,
            name
        ));
        // A rename into the name carries both paths.
        let renamed: Vec<PathBuf> = miss.iter().chain(hit.iter()).cloned().collect();
        assert!(is_patch_event(
            &EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            &renamed,
            name
        ));
        // Reading the file is not a change.
        assert!(!is_patch_event(
            &EventKind::Access(AccessKind::Any),
            &hit,
            name
        ));
        assert!(!is_patch_event(
            &EventKind::Create(CreateKind::File),
            &[],
            name
        ));
    }

    #[test]
    fn creating_the_file_in_a_missing_folder_is_seen_after_the_debounce() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Data").join("patch.big");
        let events = Arc::new(AtomicUsize::new(0));
        let (settled_tx, settled_rx) = mpsc::channel::<()>();
        let counter = events.clone();
        let watcher = PatchWatcher::start(
            &file,
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
            },
            move || {
                let _ = settled_tx.send(());
            },
        )
        .unwrap();
        assert!(watcher.is_recursive());
        assert_eq!(watcher.root(), dir.path());
        fs::create_dir(dir.path().join("Data")).unwrap();
        fs::write(&file, b"one").unwrap();
        fs::write(&file, b"two").unwrap();
        settled_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the patch file change settles");
        assert!(events.load(Ordering::SeqCst) >= 1);
        std::thread::sleep(Duration::from_millis(100));
        while settled_rx.try_recv().is_ok() {}
        // Dropping the watcher stops the thread: no further callbacks arrive.
        drop(watcher);
        fs::write(&file, b"three").unwrap();
        std::thread::sleep(DEBOUNCE + Duration::from_millis(400));
        assert!(settled_rx.try_recv().is_err());
    }
}
