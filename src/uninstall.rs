//! The Apps & features entry and `--uninstall` (S15, S16; LAUNCHER_LIFECYCLE §2.1 step 3, §7).
//!
//! **The entry.** Setup's launcher line writes `HKCU\…\Uninstall\GeneralsOnline` through an
//! [`EntryStore`] ([`entry_values`] are its values). A `--data-dir` sandbox has no store
//! ([`entry_store`]), so it never writes the real key.
//!
//! **The uninstall.** `--uninstall` runs unelevated (everything it removes lives in HKCU and
//! LocalAppData):
//!
//! 1. The installed exe copies itself to a fresh `%TEMP%\GenOnlineUninstall-…` folder and runs the
//!    copy with the same arguments (plus `--uninstall-copy <pid>`), so the installed exe can be
//!    deleted; it waits for the copy and returns its exit code.
//! 2. The copy asks once ([`Prompt`]): "Uninstall Generals Online?" with the unchecked option to
//!    also delete the data. `--silent` asks nothing and keeps the data unless `--delete-data`.
//! 3. [`remove`]: a running game blocks; a running launcher of this install is closed by its path
//!    (never by its name); then the shortcuts, the entry and the program files go
//!    (`GenOnlineLauncher.exe`, its `.old`, `Updates\`), with the option the whole data root.
//! 4. The copy removes its folder after it exited (a hidden `cmd` that retries for a while, or
//!    `MoveFileExW(MOVEFILE_DELAY_UNTIL_REBOOT)` when that cannot be started).
//!
//! **The deletion guard.** Only paths below the data root that [`AppPaths`] derives are deleted,
//! never a path read from the registry. A data root that does not look like ours
//! ([`check_data_root`]) refuses the whole uninstall. Junctions and symbolic links inside it are
//! removed as links; what they point to is never entered (`std::fs::remove_dir_all` opens every
//! entry without following reparse points; `tests/uninstall.rs` checks it with a junction).
//!
//! Never touched: the retail game folder, the Documents data folder, `HKCU\Software\GeneralsOnline`.

use crate::{
    app_state, fsutil,
    i18n::Language,
    log,
    paths::AppPaths,
    process::{self, RunningImage},
    registry::{self, Value},
    shortcut::{Place, ShortcutWriter},
    tr,
};
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

#[cfg(windows)]
mod system;
#[cfg(windows)]
pub use system::{SystemMachine, SystemPrompt, run};

const AREA: &str = "Uninstall";

/// The uninstall entry below HKCU.
pub const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\GeneralsOnline";
/// The product name people read (`DisplayName`, `Publisher`; LAUNCHER_LIFECYCLE §5).
pub const PRODUCT_NAME: &str = "Generals Online";
/// The name of the data root folder (identifiers have no space, §5).
pub const DATA_ROOT_NAME: &str = "GeneralsOnline";
/// The prefix of the `%TEMP%` folder the uninstall copy runs from.
pub const WORK_PREFIX: &str = "GenOnlineUninstall-";

pub const ARG_UNINSTALL: &str = "--uninstall";
pub const ARG_SILENT: &str = "--silent";
pub const ARG_DELETE_DATA: &str = "--delete-data";
/// Internal: the `%TEMP%` copy, with the pid of the installed exe that started it.
pub const ARG_COPY: &str = "--uninstall-copy";

// ---- The uninstall entry -----------------------------------------------------------------------

/// The uninstall entry `HKCU\…\Uninstall\GeneralsOnline`; faked in tests.
pub trait EntryStore: Send + Sync {
    /// Every value of the entry; `None` when there is none.
    fn read(&self) -> io::Result<Option<Vec<(String, Value)>>>;
    /// Replaces the entry with exactly `values`.
    fn write(&self, values: &[(String, Value)]) -> io::Result<()>;
    /// Deletes the entry; a missing one is not an error.
    fn delete(&self) -> io::Result<()>;
}

/// The real entry in HKCU.
pub struct RegistryEntry;

impl EntryStore for RegistryEntry {
    fn read(&self) -> io::Result<Option<Vec<(String, Value)>>> {
        registry::read_current_user_values(UNINSTALL_KEY)
    }

    fn write(&self, values: &[(String, Value)]) -> io::Result<()> {
        registry::replace_current_user_values(UNINSTALL_KEY, values)
    }

    fn delete(&self) -> io::Result<()> {
        registry::delete_tree(
            registry::Hive::CurrentUser,
            registry::View::Default,
            UNINSTALL_KEY,
        )
    }
}

/// The entry of these paths: the real one, or none for a `--data-dir` sandbox (which must not
/// touch the real machine; the skip is logged).
pub fn entry_store(paths: &AppPaths) -> Option<Box<dyn EntryStore>> {
    if paths.override_root().is_some() {
        log::info(
            AREA,
            "Sandbox (--data-dir): the Apps & features entry is not written or removed",
        );
        None
    } else {
        Some(Box::new(RegistryEntry))
    }
}

/// The values of the entry for the installed exe of `paths`, whose size is `exe_bytes`.
pub fn entry_values(paths: &AppPaths, exe_bytes: u64) -> Vec<(String, Value)> {
    let exe = paths.installed_exe();
    let exe = exe.to_string_lossy();
    let text = |name: &str, value: String| (name.to_owned(), Value::String(value));
    vec![
        text("DisplayName", PRODUCT_NAME.to_owned()),
        text("DisplayVersion", env!("CARGO_PKG_VERSION").to_owned()),
        text("Publisher", PRODUCT_NAME.to_owned()),
        text("DisplayIcon", exe.clone().into_owned()),
        text(
            "InstallLocation",
            paths.local_root().to_string_lossy().into_owned(),
        ),
        (
            "EstimatedSize".to_owned(),
            Value::Dword(u32::try_from(exe_bytes.div_ceil(1024)).unwrap_or(u32::MAX)),
        ),
        text("UninstallString", format!("\"{exe}\" {ARG_UNINSTALL}")),
        text(
            "QuietUninstallString",
            format!("\"{exe}\" {ARG_UNINSTALL} {ARG_SILENT}"),
        ),
        ("NoModify".to_owned(), Value::Dword(1)),
        ("NoRepair".to_owned(), Value::Dword(1)),
    ]
}

// ---- Arguments ---------------------------------------------------------------------------------

/// Whether the command line asks for the uninstall (`--uninstall` anywhere).
pub fn is_invocation(args: &[OsString]) -> bool {
    args.iter().any(|arg| arg == ARG_UNINSTALL)
}

/// The parsed `--uninstall` command line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub silent: bool,
    pub delete_data: bool,
    pub data_dir: Option<PathBuf>,
    /// Set in the `%TEMP%` copy: the pid of the installed exe that started it (it is waiting, so
    /// it is never closed).
    pub parent: Option<u32>,
}

/// Parses `--uninstall [--silent] [--delete-data] [--data-dir <absolute dir>]`.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some(ARG_UNINSTALL) => {}
            Some(ARG_SILENT) => parsed.silent = true,
            Some(ARG_DELETE_DATA) => parsed.delete_data = true,
            Some("--data-dir") => {
                let dir = iter
                    .next()
                    .map(PathBuf::from)
                    .filter(|dir| dir.is_absolute())
                    .ok_or("--data-dir needs an absolute, dedicated scratch directory")?;
                parsed.data_dir = Some(dir);
            }
            Some(ARG_COPY) => {
                let pid = iter
                    .next()
                    .and_then(|pid| pid.to_str()?.parse().ok())
                    .ok_or("--uninstall-copy needs a process id")?;
                parsed.parent = Some(pid);
            }
            _ => {
                return Err(format!(
                    "Unknown uninstall argument {:?}",
                    arg.to_string_lossy()
                ));
            }
        }
    }
    Ok(parsed)
}

// ---- The uninstall -----------------------------------------------------------------------------

/// The machine, as far as the uninstall touches it; faked in tests.
pub trait Machine {
    /// Every running process with its image path where known.
    fn running(&self) -> io::Result<Vec<RunningImage>>;
    /// Ends the process `pid` and waits for it.
    fn close(&self, pid: u32) -> io::Result<()>;
    /// Moves a file that is in use (and so cannot be deleted) out of the data root, into a place
    /// that is removed after this process exited.
    fn set_aside(&self, path: &Path) -> io::Result<()>;
}

/// What the uninstall removes from.
pub struct Removal<'a> {
    pub paths: &'a AppPaths,
    /// The shortcut places setup writes (the sandbox stand-ins with `--data-dir`).
    pub shortcuts: &'a dyn ShortcutWriter,
    /// `None` for a sandbox: no registry.
    pub entry: Option<&'a dyn EntryStore>,
    pub machine: &'a dyn Machine,
    /// Processes that are never closed (this one and the installed exe waiting for it).
    pub keep_pids: Vec<u32>,
}

/// How the uninstall ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Removed,
    /// The question was answered with Cancel: nothing changed.
    Cancelled,
    /// A game runs (its process names): nothing changed.
    Blocked(Vec<String>),
    /// The data root does not look like ours: nothing changed.
    Refused(String),
    /// Something could not be removed (the first reason); the rest was still removed.
    Failed(String),
}

impl Outcome {
    /// The process exit code: 0 removed, 1 failed, 2 cancelled, 3 blocked by a game, 4 refused.
    pub fn exit_code(&self) -> i32 {
        match self {
            Outcome::Removed => 0,
            Outcome::Failed(_) => 1,
            Outcome::Cancelled => 2,
            Outcome::Blocked(_) => 3,
            Outcome::Refused(_) => 4,
        }
    }
}

/// The deletion guard: `root` must be an absolute `…\GeneralsOnline` folder below some parent
/// folder (never a drive root, the profile or any other folder), written without `..`, and not
/// itself a junction or symbolic link.
pub fn check_data_root(root: &Path) -> Result<(), String> {
    let refuse = |why: &str| {
        Err(format!(
            "Refusing to delete below {}: {why}",
            root.display()
        ))
    };
    if !root.is_absolute() {
        return refuse("the folder is not absolute");
    }
    if fsutil::normalize_lexical(root) != root {
        return refuse("the folder is not a plain path");
    }
    let named_ours = root
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(DATA_ROOT_NAME));
    if !named_ours {
        return refuse("the folder is not a Generals Online data folder");
    }
    if root.parent().and_then(Path::parent).is_none() {
        return refuse("the folder is directly below a drive root");
    }
    match fsutil::is_reparse_point(root) {
        Ok(true) => refuse("the folder is a junction or symbolic link"),
        Ok(false) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => refuse(&error.to_string()),
    }
}

/// The running games (their file names); an enumeration failure is an error (fail closed).
pub fn running_games(machine: &dyn Machine) -> io::Result<Vec<String>> {
    let mut games: Vec<String> = machine
        .running()?
        .into_iter()
        .filter(|image| process::is_game_image(&image.file_name))
        .map(|image| image.file_name)
        .collect();
    games.sort();
    games.dedup();
    Ok(games)
}

/// Deleting a running exe fails with access denied (5); an open file with a sharing violation (32).
fn in_use(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(32)
}

/// Whether `a` and `b` name the same file. Both go through their folder's real path first, so a
/// short (8.3) and a long spelling of the same folder match: a process image or a shortcut target
/// carries whichever form it was started or written with. The file itself may already be gone.
fn same_path(a: &Path, b: &Path) -> bool {
    let (a, b) = (resolved(a), resolved(b));
    fsutil::is_within_or_equal(&a, &b) && fsutil::is_within_or_equal(&b, &a)
}

/// `path` with its folder resolved (`fs::canonicalize`), else as given.
fn resolved(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(folder), Some(name)) => fs::canonicalize(folder)
            .map(|folder| folder.join(name))
            .unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    }
}

/// Removes this install: see the module documentation. Every step is tried; the first failure is
/// reported. Nothing changes when the data root is refused or a game runs.
pub fn remove(removal: &Removal<'_>, delete_data: bool) -> Outcome {
    let paths = removal.paths;
    let root = paths.local_root();
    if let Err(reason) = check_data_root(root) {
        log::warning(AREA, &reason);
        return Outcome::Refused(reason);
    }
    let images = match removal.machine.running() {
        Ok(images) => images,
        Err(error) => {
            let message = format!("The running programs could not be listed: {error}");
            log::warning(AREA, &message);
            return Outcome::Failed(message);
        }
    };
    let mut games: Vec<String> = images
        .iter()
        .filter(|image| process::is_game_image(&image.file_name))
        .map(|image| image.file_name.clone())
        .collect();
    if !games.is_empty() {
        games.sort();
        games.dedup();
        log::info(
            AREA,
            &format!("A game is running ({}); nothing removed", games.join(", ")),
        );
        return Outcome::Blocked(games);
    }

    let mut failure: Option<String> = None;
    let mut fail = |what: String| {
        log::warning(AREA, &what);
        failure.get_or_insert(what);
    };

    // A launcher of this install, found by its path (a launcher elsewhere is not ours).
    let installed = paths.installed_exe();
    for image in &images {
        let ours = image
            .path
            .as_deref()
            .is_some_and(|path| same_path(path, &installed));
        if ours && !removal.keep_pids.contains(&image.pid) {
            match removal.machine.close(image.pid) {
                Ok(()) => log::info(AREA, &format!("Closed the launcher ({})", image.pid)),
                Err(error) => fail(format!(
                    "The running launcher ({}) could not be closed: {error}",
                    image.pid
                )),
            }
        }
    }

    for place in [Place::Desktop, Place::StartMenu] {
        if let Some(link) = removal.shortcuts.path(place) {
            match fs::remove_file(&link) {
                Ok(()) => log::info(AREA, &format!("Removed the shortcut {}", link.display())),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => fail(format!("{}: {error}", link.display())),
            }
        }
    }
    // An upgrade takes over the old launcher's shortcuts under their own names (S10): every
    // link directly in the shortcut folders that starts the installed exe goes too.
    let installed = removal.paths.installed_exe();
    for place in [Place::Desktop, Place::StartMenu] {
        let Some(folder) = removal
            .shortcuts
            .path(place)
            .and_then(|link| link.parent().map(Path::to_path_buf))
        else {
            continue;
        };
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for link in entries.flatten().map(|entry| entry.path()) {
            let is_link = link
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"));
            if !is_link || !link.is_file() {
                continue;
            }
            let ours = matches!(
                removal.shortcuts.target(&link),
                Ok(Some(target)) if same_path(&target, &installed)
            );
            if ours {
                match fs::remove_file(&link) {
                    Ok(()) => {
                        log::info(AREA, &format!("Removed the shortcut {}", link.display()));
                    }
                    Err(error) => fail(format!("{}: {error}", link.display())),
                }
            }
        }
    }

    match removal.entry {
        Some(entry) => match entry.delete() {
            Ok(()) => log::info(AREA, "Removed the Apps & features entry"),
            Err(error) => fail(format!("The Apps & features entry: {error}")),
        },
        None => log::info(AREA, "Sandbox (--data-dir): no Apps & features entry"),
    }

    // The program files. An exe that is in use (the installed exe waiting for this copy) cannot
    // be deleted, but it can be moved; it is set aside and removed after this process exited.
    for exe in [installed.clone(), paths.replaced_exe()] {
        match fs::remove_file(&exe) {
            Ok(()) => log::info(AREA, &format!("Removed {}", exe.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if in_use(&error) => match removal.machine.set_aside(&exe) {
                Ok(()) => log::info(AREA, &format!("{} is in use; set aside", exe.display())),
                Err(aside) => fail(format!("{}: {error}; {aside}", exe.display())),
            },
            Err(error) => fail(format!("{}: {error}", exe.display())),
        }
    }
    let updates = crate::updater::prepare::updates_root(root);
    match fs::remove_dir_all(&updates) {
        Ok(()) => log::info(AREA, &format!("Removed {}", updates.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => fail(format!("{}: {error}", updates.display())),
    }

    if delete_data {
        match fs::remove_dir_all(root) {
            Ok(()) => log::info(AREA, &format!("Removed {}", root.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => fail(format!("{}: {error}", root.display())),
        }
    } else {
        log::info(
            AREA,
            "Kept the downloaded content, settings and logs (the option was not chosen)",
        );
    }

    match failure {
        None => {
            log::info(AREA, "Generals Online was uninstalled");
            Outcome::Removed
        }
        Some(message) => Outcome::Failed(message),
    }
}

/// The size of everything below `root` in bytes; links are not followed and unreadable entries
/// count as nothing.
pub fn folder_size(root: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| match fs::symlink_metadata(entry.path()) {
            Ok(meta)
                if meta.is_dir() && !fsutil::is_reparse_point(&entry.path()).unwrap_or(true) =>
            {
                folder_size(&entry.path())
            }
            Ok(meta) if meta.is_file() => meta.len(),
            _ => 0,
        })
        .sum()
}

// ---- Asking and telling ------------------------------------------------------------------------

/// The question and the messages of an interactive uninstall; faked in tests.
pub trait Prompt {
    /// Asks "Uninstall Generals Online?" with the data option (ticked when `delete_data`).
    /// `None` is Cancel; `Some(delete)` is Uninstall with the option's state.
    fn ask(&self, texts: &Question) -> Option<bool>;
    /// Shows a message (an error when `error`).
    fn tell(&self, language: Language, text: &str, error: bool);
}

/// The texts of the question, in the player's language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub language: Language,
    pub title: String,
    pub content: String,
    pub option: String,
    pub uninstall: String,
    /// The option starts ticked (`--delete-data` without `--silent`).
    pub delete_data: bool,
}

/// `12.3 GB` (one decimal, the language's decimal separator).
pub fn format_gb(bytes: u64, language: Language) -> String {
    #[allow(clippy::cast_precision_loss)]
    let mut value = format!("{:.1}", bytes as f64 / 1024.0 / 1024.0 / 1024.0);
    if language.decimal_comma() {
        value = value.replace('.', ",");
    }
    tr!(language, "{value} GB", value)
}

/// The question for a data root of `data_bytes`.
pub fn question(language: Language, data_bytes: u64, delete_data: bool) -> Question {
    let size = language
        .isolate(&format_gb(data_bytes, language))
        .into_owned();
    Question {
        language,
        title: tr!(language, "Uninstall Generals Online?").to_owned(),
        content: tr!(
            language,
            "This removes the launcher, its shortcuts and its entry in Apps & features. Your games stay as they are."
        )
        .to_owned(),
        option: tr!(
            language,
            "Also delete downloaded game content, settings and logs ({size})",
            size
        ),
        uninstall: tr!(language, "Uninstall").to_owned(),
        delete_data,
    }
}

/// The message after an uninstall (none after Cancel).
pub fn outcome_text(outcome: &Outcome, language: Language) -> Option<String> {
    match outcome {
        Outcome::Removed => Some(tr!(language, "Generals Online was uninstalled.").to_owned()),
        Outcome::Cancelled => None,
        Outcome::Blocked(games) => {
            let games = language
                .isolate(&games.join(language.list_separator()))
                .into_owned();
            Some(tr!(
                language,
                "Close the game before uninstalling Generals Online. Still running: {games}",
                games
            ))
        }
        Outcome::Refused(message) | Outcome::Failed(message) => {
            let message = language.isolate(message).into_owned();
            Some(tr!(
                language,
                "Generals Online could not be uninstalled completely: {message}",
                message
            ))
        }
    }
}

/// The player's language: the launcher's saved choice, else Windows'.
pub fn language_of(paths: &AppPaths) -> Language {
    app_state::load_ui_state(&paths.ui_state())
        .ok()
        .flatten()
        .map_or_else(Language::system, |state| state.language)
}

/// One uninstall after the `%TEMP%` hand-over: asks (unless `--silent`), removes and tells.
pub fn perform(args: &Args, removal: &Removal<'_>, prompt: &dyn Prompt) -> Outcome {
    let language = language_of(removal.paths);
    let tell = |outcome: &Outcome| {
        if !args.silent
            && let Some(text) = outcome_text(outcome, language)
        {
            prompt.tell(language, &text, !matches!(outcome, Outcome::Removed));
        }
    };
    // Nothing is asked when nothing could be removed anyway.
    let early = match check_data_root(removal.paths.local_root()) {
        Err(reason) => Some(Outcome::Refused(reason)),
        Ok(()) => match running_games(removal.machine) {
            Ok(games) if !games.is_empty() => Some(Outcome::Blocked(games)),
            _ => None,
        },
    };
    if let Some(outcome) = early {
        log::warning(AREA, &format!("Not uninstalled: {outcome:?}"));
        tell(&outcome);
        return outcome;
    }
    let delete_data = if args.silent {
        args.delete_data
    } else {
        let size = folder_size(removal.paths.local_root());
        match prompt.ask(&question(language, size, args.delete_data)) {
            Some(delete) => delete,
            None => {
                log::info(AREA, "Cancelled; nothing changed");
                return Outcome::Cancelled;
            }
        }
    };
    log::info(
        AREA,
        &format!(
            "Uninstalling{} ({})",
            if delete_data { " with the data" } else { "" },
            removal.paths.local_root().display()
        ),
    );
    let outcome = remove(removal, delete_data);
    tell(&outcome);
    outcome
}
