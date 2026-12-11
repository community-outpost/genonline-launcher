//! The process table abstraction and the checks built on it.

use super::names::{
    GameProcess, is_bootstrapper_name, is_game_image, is_game_process_name, is_process_of,
    is_retail_name,
};
use super::spawn::GameChild;
use crate::game::{detect::Game, paths::AppPaths};
use std::{
    io,
    path::{Path, PathBuf},
};

/// Enumerates every process as `(name without extension, pid)`.
pub trait ProcessTable: Send + Sync {
    fn processes(&self) -> io::Result<Vec<GameProcess>>;

    fn visible_window_pids(&self) -> io::Result<Vec<u32>> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    /// A handle that outlives the process `pid`, so its exit code can be read after it ends.
    fn watch(&self, _pid: u32) -> Option<Box<dyn GameChild>> {
        None
    }
}

/// One enumeration shared by every check of one poll: a Toolhelp snapshot takes milliseconds
/// (about 20 ms with 900 processes), and the 1 s poll asks the table several questions.
pub struct Snapshot<'a> {
    table: &'a dyn ProcessTable,
    processes: std::sync::OnceLock<Result<Vec<GameProcess>, io::ErrorKind>>,
}

impl<'a> Snapshot<'a> {
    pub fn new(table: &'a dyn ProcessTable) -> Self {
        Self {
            table,
            processes: std::sync::OnceLock::new(),
        }
    }
}

impl ProcessTable for Snapshot<'_> {
    fn processes(&self) -> io::Result<Vec<GameProcess>> {
        self.processes
            .get_or_init(|| self.table.processes().map_err(|error| error.kind()))
            .clone()
            .map_err(io::Error::from)
    }

    fn visible_window_pids(&self) -> io::Result<Vec<u32>> {
        self.table.visible_window_pids()
    }

    fn watch(&self, pid: u32) -> Option<Box<dyn GameChild>> {
        self.table.watch(pid)
    }
}

/// Whether a game process of `game` (any game when `None`) shows a window. A table that cannot
/// tell which windows are visible counts as yes, so a start never hangs on it.
pub(super) fn game_window_visible(table: &dyn ProcessTable, game: Option<Game>) -> bool {
    let (Ok(pids), Ok(all)) = (table.visible_window_pids(), table.processes()) else {
        return true;
    };
    all.iter()
        .any(|p| is_of(&p.name, game) && !is_bootstrapper_name(&p.name) && pids.contains(&p.pid))
}

/// A Generals Online process of `game`, or of either game when `None`.
pub(super) fn is_of(name: &str, game: Option<Game>) -> bool {
    game.map_or_else(
        || is_game_process_name(name),
        |game| is_process_of(name, game),
    )
}

/// Enumeration failures count as "not running".
pub fn is_game_running(table: &dyn ProcessTable) -> bool {
    table
        .processes()
        .map(|all| all.iter().any(|p| is_game_process_name(&p.name)))
        .unwrap_or(false)
}

/// Whether a Generals Online client of `game` runs ([`is_process_of`]), not counting an Easy
/// Anti-Cheat bootstrapper, which may outlive the game. Enumeration failures count as not running.
pub fn is_running_for(table: &dyn ProcessTable, game: Game) -> bool {
    table
        .processes()
        .map(|all| {
            all.iter()
                .any(|p| is_process_of(&p.name, game) && !is_bootstrapper_name(&p.name))
        })
        .unwrap_or(false)
}

/// An enumeration failure counts as running, because a running game rewrites its Options.ini on exit.
pub fn any_game_running(table: &dyn ProcessTable) -> bool {
    table.processes().map_or(true, |all| {
        all.iter()
            .any(|p| is_game_process_name(&p.name) || is_retail_name(&p.name))
    })
}

/// `"name (pid), ..."` or `"unavailable"`.
pub fn describe_running_processes(table: &dyn ProcessTable) -> String {
    match table.processes() {
        Ok(all) => all
            .iter()
            .filter(|p| is_game_process_name(&p.name))
            .map(|p| format!("{} ({})", p.name, p.pid))
            .collect::<Vec<_>>()
            .join(", "),
        Err(_) => "unavailable".to_owned(),
    }
}

/// A running process with its file name (`generals.exe`) and, when this process may query it,
/// the full path of its image (the uninstall closes a launcher by its path, not its name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningImage {
    pub pid: u32,
    pub file_name: String,
    pub path: Option<PathBuf>,
}

/// A running retail game, named by the archives of its folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetailGame {
    ZeroHour,
    Generals,
    /// The image path cannot be read, for example of an elevated game.
    Unknown,
}

/// The retail game that runs, if any. `images` is read only when the cheap name check finds
/// retail, because it opens every process.
pub fn running_retail(
    table: &dyn ProcessTable,
    images: impl FnOnce() -> io::Result<Vec<RunningImage>>,
) -> Option<RetailGame> {
    let found = table
        .processes()
        .ok()?
        .iter()
        .any(|p| is_retail_name(&p.name));
    if !found {
        return None;
    }
    let game = images().ok().and_then(|images| {
        images
            .iter()
            .filter(|i| {
                let lower = i.file_name.to_ascii_lowercase();
                is_retail_name(lower.strip_suffix(".exe").unwrap_or(&lower))
            })
            .find_map(|i| crate::game::detect::game_of_folder(i.path.as_deref()?.parent()?))
    });
    Some(match game {
        Some(Game::ZeroHour) => RetailGame::ZeroHour,
        Some(Game::Generals) => RetailGame::Generals,
        None => RetailGame::Unknown,
    })
}

/// Whether a process runs from `folder`: its image lies below it. A
/// game process whose path cannot be read ([`is_game_image`]) counts too, since it may run from
/// there.
pub fn any_runs_from(images: &[RunningImage], folder: &Path) -> bool {
    images.iter().any(|image| match &image.path {
        Some(path) => crate::platform::fsutil::is_strictly_within(folder, path),
        None => is_game_image(&image.file_name),
    })
}

/// Whether a client of `game` runs from its AppData game folder ([`any_runs_from`]), and a game
/// process whose path cannot be read counts as running).
pub fn game_client_running(images: &[RunningImage], paths: &AppPaths, game: Game) -> bool {
    let folder = crate::game::layout::game_folder(
        paths,
        game,
        crate::game::layout::Location::AppData,
        std::path::Path::new(""),
    );
    any_runs_from(images, &folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::launch::testing::{FailingTable, FakeTable};
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_process_runs_from_a_client_folder_by_its_image_path() {
        let image = |name: &str, path: Option<&str>| RunningImage {
            pid: 1,
            file_name: name.into(),
            path: path.map(PathBuf::from),
        };
        let folder = Path::new(r"C:\Users\p\AppData\Local\GeneralsOnline\client\live");
        let inside = image(
            "generalsonline.exe",
            Some(r"C:\Users\p\AppData\Local\GeneralsOnline\CLIENT\Live\generalsonline.exe"),
        );
        let elsewhere = image("generals.exe", Some(r"C:\Games\Zero Hour\generals.exe"));
        let sibling = image(
            "generalsonline.exe",
            Some(r"C:\Users\p\AppData\Local\GeneralsOnline\client\live-old\generalsonline.exe"),
        );
        let unreadable_game = image("generals.exe", None);
        let unreadable_other = image("explorer.exe", None);
        assert!(any_runs_from(&[elsewhere.clone(), inside], folder));
        assert!(!any_runs_from(&[elsewhere.clone(), sibling], folder));
        assert!(any_runs_from(&[unreadable_game], folder));
        assert!(!any_runs_from(&[elsewhere, unreadable_other], folder));
    }

    fn image(file_name: &str, path: Option<PathBuf>) -> RunningImage {
        RunningImage {
            pid: 7,
            file_name: file_name.into(),
            path,
        }
    }

    #[test]
    fn running_retail_names_the_game_by_its_folder() {
        let zero_hour = tempfile::tempdir().unwrap();
        std::fs::write(
            zero_hour
                .path()
                .join(crate::game::detect::ZERO_HOUR_VALIDATION_FILE),
            b"x",
        )
        .unwrap();
        let generals = tempfile::tempdir().unwrap();
        std::fs::write(
            generals
                .path()
                .join(crate::game::detect::GENERALS_VALIDATION_FILE),
            b"x",
        )
        .unwrap();
        let table = FakeTable(Arc::new(Mutex::new(vec!["explorer", "game.dat"])));
        let found = |images: Vec<RunningImage>| running_retail(&table, || Ok(images));
        assert_eq!(
            found(vec![image(
                "game.dat",
                Some(zero_hour.path().join("game.dat"))
            )]),
            Some(RetailGame::ZeroHour)
        );
        assert_eq!(
            found(vec![image(
                "Generals.exe",
                Some(generals.path().join("Generals.exe"))
            )]),
            Some(RetailGame::Generals)
        );
        assert_eq!(
            found(vec![image("game.dat", None)]),
            Some(RetailGame::Unknown)
        );
    }

    #[test]
    fn running_retail_is_none_without_a_retail_process_and_never_reads_the_images() {
        let table = FakeTable(Arc::new(Mutex::new(vec![
            "genonline_zerohour",
            "genonline_generals",
            "explorer",
        ])));
        assert_eq!(
            running_retail(&table, || panic!("the images are read only for retail")),
            None
        );
        assert_eq!(running_retail(&FailingTable, || Ok(Vec::new())), None);
    }

    #[test]
    fn stop_and_the_session_never_count_retail_as_the_game() {
        for name in ["generals", "Generals", "game.dat"] {
            assert!(!is_game_process_name(name));
            assert!(is_retail_name(name));
        }
        let table = FakeTable(Arc::new(Mutex::new(vec!["generals", "game.dat"])));
        assert!(!is_game_running(&table));
    }

    #[test]
    fn any_game_that_writes_options_ini_counts_retail_and_a_failed_enumeration() {
        for names in [
            vec!["generals"],
            vec!["game.dat"],
            vec!["genonline_zerohour"],
        ] {
            assert!(any_game_running(&FakeTable(Arc::new(Mutex::new(names)))));
        }
        assert!(any_game_running(&FailingTable));
        assert!(!any_game_running(&FakeTable(Arc::new(Mutex::new(vec![
            "explorer"
        ])))));
    }

    #[test]
    fn table_helpers_describe_and_swallow_errors() {
        let table = FakeTable(Arc::new(Mutex::new(vec![
            "explorer",
            "genonline_zerohour",
            "eac_launch_genonline",
        ])));
        assert!(is_game_running(&table));
        assert_eq!(
            describe_running_processes(&table),
            "genonline_zerohour (101), eac_launch_genonline (102)"
        );
        assert!(!is_game_running(&FailingTable));
        assert_eq!(describe_running_processes(&FailingTable), "unavailable");
        let idle = FakeTable(Arc::new(Mutex::new(vec!["explorer"])));
        assert!(!is_game_running(&idle));
        assert_eq!(describe_running_processes(&idle), "");
    }

    /// A Zero Hour client runs only for Zero Hour, a Generals client only for Generals, while the
    /// checks that mean any game still see both.
    #[test]
    fn a_client_runs_only_for_its_own_game() {
        let zero_hour = FakeTable(Arc::new(Mutex::new(vec![
            "explorer",
            "genonline_zerohour",
            "genonline_zerohour",
        ])));
        assert!(is_running_for(&zero_hour, Game::ZeroHour));
        assert!(!is_running_for(&zero_hour, Game::Generals));
        assert!(is_game_running(&zero_hour) && any_game_running(&zero_hour));
        let generals = FakeTable(Arc::new(Mutex::new(vec!["genonline_generals"])));
        assert!(is_running_for(&generals, Game::Generals));
        assert!(!is_running_for(&generals, Game::ZeroHour));
        assert!(is_game_running(&generals) && any_game_running(&generals));
        assert!(!is_running_for(&FailingTable, Game::ZeroHour));
    }

    #[test]
    fn a_snapshot_enumerates_once_for_every_check_of_a_poll() {
        struct Counting(FakeTable, std::sync::atomic::AtomicUsize);
        impl ProcessTable for Counting {
            fn processes(&self) -> io::Result<Vec<GameProcess>> {
                self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.0.processes()
            }
        }
        let table = Counting(
            FakeTable(Arc::new(Mutex::new(vec!["genonline_zerohour"]))),
            Default::default(),
        );
        let snapshot = Snapshot::new(&table);
        assert!(is_game_running(&snapshot) && is_running_for(&snapshot, Game::ZeroHour));
        assert!(!is_running_for(&snapshot, Game::Generals));
        assert_eq!(running_retail(&snapshot, || unreachable!()), None);
        assert_eq!(table.1.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!is_running_for(
            &Snapshot::new(&FailingTable),
            Game::ZeroHour
        ));
    }
}
