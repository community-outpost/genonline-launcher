//! The `--uninstall` path is tested through the library's public
//! interface, against a `--data-dir` sandbox with a fake entry, fake processes and a fake prompt.
//! No test touches the real registry, LocalAppData, shortcuts or processes.

use genonline_launcher::{
    Language,
    game::{launch::RunningImage, paths::AppPaths},
    launcher::uninstall::{
        self, Args, EntryStore, Machine, Outcome, Prompt, Question, Removal, check_data_root,
        perform,
    },
    platform::{
        profile::{self, Profile},
        registry::Value,
        shortcut::{Folders, Place, ShortcutWriter},
    },
};
use std::{
    cell::RefCell,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

struct FakeEntry(Mutex<Option<Vec<(String, Value)>>>);

impl FakeEntry {
    fn present() -> Self {
        Self(Mutex::new(Some(vec![(
            "DisplayName".to_owned(),
            Value::String("Generals Online".into()),
        )])))
    }
    fn exists(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }
}

impl EntryStore for FakeEntry {
    fn read(&self) -> io::Result<Option<Vec<(String, Value)>>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn write(&self, values: &[(String, Value)]) -> io::Result<()> {
        *self.0.lock().unwrap() = Some(values.to_vec());
        Ok(())
    }
    fn delete(&self) -> io::Result<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

/// Holds the running processes, records the ones closed, and moves files in use to `aside`.
struct FakeMachine {
    images: Vec<RunningImage>,
    closed: RefCell<Vec<u32>>,
    aside: PathBuf,
}

impl FakeMachine {
    fn idle(aside: &Path) -> Self {
        Self {
            images: Vec::new(),
            closed: RefCell::new(Vec::new()),
            aside: aside.to_path_buf(),
        }
    }
    fn running(aside: &Path, images: Vec<RunningImage>) -> Self {
        Self {
            images,
            ..Self::idle(aside)
        }
    }
}

impl Machine for FakeMachine {
    fn running(&self) -> io::Result<Vec<RunningImage>> {
        Ok(self.images.clone())
    }
    fn close(&self, pid: u32) -> io::Result<()> {
        self.closed.borrow_mut().push(pid);
        Ok(())
    }
    fn set_aside(&self, path: &Path) -> io::Result<()> {
        fs::rename(path, self.aside.join(path.file_name().unwrap()))
    }
}

/// Answers the question with `answer`, and records the question and every message.
struct FakePrompt {
    answer: Option<bool>,
    asked: RefCell<Vec<Question>>,
    told: RefCell<Vec<(String, bool)>>,
}

impl FakePrompt {
    fn answering(answer: Option<bool>) -> Self {
        Self {
            answer,
            asked: RefCell::new(Vec::new()),
            told: RefCell::new(Vec::new()),
        }
    }
}

impl Prompt for FakePrompt {
    fn ask(&self, texts: &Question) -> Option<bool> {
        self.asked.borrow_mut().push(texts.clone());
        self.answer
    }
    fn tell(&self, _language: Language, text: &str, error: bool) {
        self.told.borrow_mut().push((text.to_owned(), error));
    }
}

/// A sandbox with an installed launcher: the exe, its `.old`, `Updates\`, the data files and both shortcuts, plus a retail game folder that must stay.
struct Sandbox {
    dir: tempfile::TempDir,
    paths: AppPaths,
    shortcuts: Box<dyn ShortcutWriter>,
    aside: tempfile::TempDir,
}

impl Sandbox {
    fn installed() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let root = paths.local_root();
        fs::create_dir_all(root.join("Updates").join("launcher-1.0.14")).unwrap();
        fs::write(
            root.join("Updates")
                .join("launcher-1.0.14")
                .join("genonline_launcher.exe"),
            b"update",
        )
        .unwrap();
        fs::write(paths.installed_exe(), b"installed launcher").unwrap();
        fs::write(paths.replaced_exe(), b"replaced launcher").unwrap();
        for file in ["settings.launcher.json", "queue.json"] {
            fs::write(root.join(file), b"{}").unwrap();
        }
        // The player's language (the question is in English), in the merged launcher settings.
        fs::write(
            paths.ui_state(),
            br#"{"ui":{"schema":1,"language":"English"}}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::write(root.join("logs").join("genonline_launcher.log"), b"log").unwrap();
        fs::create_dir_all(root.join("packs")).unwrap();
        fs::write(root.join("packs").join("content.big"), vec![0u8; 4096]).unwrap();
        let shortcuts: Box<dyn ShortcutWriter> =
            Box::new(profile::Active::shortcuts(&Folders::sandbox(dir.path())));
        for place in [Place::Desktop, Place::StartMenu] {
            let link = shortcuts.path(place).unwrap();
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            fs::write(link, b"link").unwrap();
        }
        fs::create_dir_all(paths.game_data_dir()).unwrap();
        fs::write(paths.game_data_dir().join("settings.json"), b"{}").unwrap();
        fs::create_dir_all(dir.path().join("Games").join("Zero Hour")).unwrap();
        fs::write(
            dir.path().join("Games").join("Zero Hour").join("game.dat"),
            b"retail",
        )
        .unwrap();
        Self {
            dir,
            paths,
            shortcuts,
            aside: tempfile::tempdir().unwrap(),
        }
    }

    fn removal<'a>(&'a self, entry: &'a FakeEntry, machine: &'a FakeMachine) -> Removal<'a> {
        Removal {
            paths: &self.paths,
            shortcuts: self.shortcuts.as_ref(),
            entry: Some(entry as &dyn EntryStore),
            machine,
            keep_pids: vec![7],
        }
    }

    fn root(&self) -> &Path {
        self.paths.local_root()
    }

    /// What the uninstall never touches is still there.
    fn assert_untouched_outside(&self) {
        assert_eq!(
            fs::read(self.paths.game_data_dir().join("settings.json")).unwrap(),
            b"{}"
        );
        assert_eq!(
            fs::read(
                self.dir
                    .path()
                    .join("Games")
                    .join("Zero Hour")
                    .join("game.dat")
            )
            .unwrap(),
            b"retail"
        );
    }

    fn shortcuts_exist(&self) -> [bool; 2] {
        [Place::Desktop, Place::StartMenu].map(|place| self.shortcuts.path(place).unwrap().exists())
    }
}

fn image(pid: u32, file_name: &str, path: Option<&Path>) -> RunningImage {
    RunningImage {
        pid,
        file_name: file_name.to_owned(),
        path: path.map(Path::to_path_buf),
    }
}

/// Creates a directory junction `link` to `target` (no administrator rights needed).
fn junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .arg("/c")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "mklink /J failed");
}

fn interactive() -> Args {
    Args::default()
}

/// A shortcut an upgrade took over keeps the old launcher's name, so the uninstall removes every link in the shortcut folders (pinned taskbar included) that starts the installed exe, whatever its name, and links to anything else stay.
#[test]
fn an_uninstall_removes_taken_over_shortcuts_by_their_target() {
    let sandbox = Sandbox::installed();
    let desktop = sandbox.shortcuts.path(Place::Desktop).unwrap();
    let programs = sandbox.shortcuts.path(Place::StartMenu).unwrap();
    let taskbar = Folders::sandbox(sandbox.dir.path()).taskbar.unwrap();
    fs::create_dir_all(&taskbar).unwrap();
    let taken_over = [
        desktop.with_file_name("GeneralsOnline Launcher.lnk"),
        programs.with_file_name("GeneralsOnline.lnk"),
        taskbar.join("GeneralsOnline.lnk"),
    ];
    for link in &taken_over {
        sandbox
            .shortcuts
            .write_at(link, &sandbox.paths.installed_exe())
            .unwrap();
    }
    let game = sandbox
        .dir
        .path()
        .join("Games")
        .join("Zero Hour")
        .join("game.dat");
    let unrelated = desktop.with_file_name("Zero Hour.lnk");
    sandbox.shortcuts.write_at(&unrelated, &game).unwrap();

    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let outcome = perform(
        &interactive(),
        &sandbox.removal(&entry, &machine),
        &FakePrompt::answering(Some(false)),
    );
    assert_eq!(outcome, Outcome::Removed);
    for link in &taken_over {
        assert!(!link.exists(), "{}", link.display());
    }
    assert_eq!(sandbox.shortcuts_exist(), [false, false]);
    assert!(unrelated.exists());
    sandbox.assert_untouched_outside();
}

/// Without the option, the shortcuts, the entry and the program files go, and settings.launcher.json, queue.json, logs and the content stay.
#[test]
fn an_uninstall_without_the_option_keeps_the_data() {
    let sandbox = Sandbox::installed();
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let prompt = FakePrompt::answering(Some(false));
    let outcome = perform(&interactive(), &sandbox.removal(&entry, &machine), &prompt);
    assert_eq!(outcome, Outcome::Removed);
    assert_eq!(outcome.exit_code(), 0);
    let root = sandbox.root();
    assert!(!sandbox.paths.installed_exe().exists());
    assert!(!sandbox.paths.replaced_exe().exists());
    assert!(!root.join("Updates").exists());
    assert_eq!(sandbox.shortcuts_exist(), [false, false]);
    assert!(!entry.exists());
    for kept in [
        "settings.launcher.json",
        "queue.json",
        r"logs\genonline_launcher.log",
        r"packs\content.big",
    ] {
        assert!(root.join(kept).exists(), "{kept}");
    }
    sandbox.assert_untouched_outside();
    // Asked once, with the option unticked and the size of the data folder.
    let asked = prompt.asked.borrow();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].title, "Uninstall Generals Online?");
    assert_eq!(
        asked[0].option,
        "Also delete downloaded game content, settings and logs (0.0 GB)"
    );
    assert!(!asked[0].delete_data);
    assert_eq!(
        *prompt.told.borrow(),
        [("Generals Online was uninstalled.".to_owned(), false)]
    );
}

/// With the option ticked, the whole data root goes as well.
#[test]
fn an_uninstall_with_the_option_removes_the_data_root() {
    let sandbox = Sandbox::installed();
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let prompt = FakePrompt::answering(Some(true));
    let outcome = perform(&interactive(), &sandbox.removal(&entry, &machine), &prompt);
    assert_eq!(outcome, Outcome::Removed);
    assert!(!sandbox.root().exists());
    assert!(sandbox.root().parent().unwrap().exists());
    assert_eq!(sandbox.shortcuts_exist(), [false, false]);
    assert!(!entry.exists());
    sandbox.assert_untouched_outside();
}

/// The deletion guard: a junction inside the data root is removed as a link, and the folder it points to keeps its files.
#[cfg(windows)]
#[test]
fn a_junction_inside_the_data_root_is_not_followed() {
    let sandbox = Sandbox::installed();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("precious.txt"), b"keep me").unwrap();
    junction(&sandbox.root().join("packs").join("linked"), outside.path());
    junction(
        &sandbox.root().join("Updates").join("linked"),
        outside.path(),
    );
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let outcome = perform(
        &interactive(),
        &sandbox.removal(&entry, &machine),
        &FakePrompt::answering(Some(true)),
    );
    assert_eq!(outcome, Outcome::Removed);
    assert!(!sandbox.root().exists());
    assert_eq!(
        fs::read(outside.path().join("precious.txt")).unwrap(),
        b"keep me"
    );
}

/// The channel folders of a game folder are junctions: an uninstall removes them as links, and a
/// version folder outside the data root that one points at is not entered.
#[cfg(windows)]
#[test]
fn the_channel_junctions_of_a_game_folder_are_removed_and_not_entered() {
    let sandbox = Sandbox::installed();
    let outside = tempfile::tempdir().unwrap();
    let version = outside.path().join("genonline_zerohour@1");
    fs::create_dir_all(&version).unwrap();
    fs::write(version.join("genonline_zerohour.exe"), b"exe").unwrap();
    let game_folder = sandbox.root().join("zerohour");
    fs::create_dir_all(game_folder.join("versions").join("genonline_zerohour@2")).unwrap();
    genonline_launcher::platform::junction::create(&game_folder.join("live"), &version).unwrap();
    genonline_launcher::platform::junction::create(
        &game_folder.join("test"),
        &game_folder.join("versions").join("genonline_zerohour@2"),
    )
    .unwrap();
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let outcome = perform(
        &interactive(),
        &sandbox.removal(&entry, &machine),
        &FakePrompt::answering(Some(true)),
    );
    assert_eq!(outcome, Outcome::Removed);
    assert!(!sandbox.root().exists());
    assert_eq!(
        fs::read(version.join("genonline_zerohour.exe")).unwrap(),
        b"exe"
    );
}

/// The deletion guard: a data root that does not look like ours refuses the whole uninstall.
#[test]
fn a_data_root_that_is_not_ours_is_refused() {
    for root in [
        r"C:\",
        r"C:\Users\x",
        r"C:\Users\x\AppData\Local",
        r"D:\Games\Zero Hour",
        r"C:\genonline",
        r"C:\Users\x\AppData\Local\genonline\..\Microsoft",
        r"relative\genonline",
    ] {
        assert!(check_data_root(Path::new(root)).is_err(), "{root}");
    }
    assert!(check_data_root(Path::new(r"C:\Users\x\AppData\Local\genonline")).is_ok());
}

/// The deletion guard: a data root that is itself a junction is refused: nothing is removed,
/// neither there nor where it points.
#[cfg(windows)]
#[test]
fn a_data_root_that_is_a_junction_is_refused() {
    let sandbox = Sandbox::installed();
    let target = tempfile::tempdir().unwrap();
    fs::write(target.path().join("genonline_launcher.exe"), b"elsewhere").unwrap();
    let moved = sandbox.root().with_file_name("GeneralsOnline.real");
    fs::rename(sandbox.root(), &moved).unwrap();
    junction(sandbox.root(), target.path());
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let prompt = FakePrompt::answering(Some(true));
    let outcome = perform(&interactive(), &sandbox.removal(&entry, &machine), &prompt);
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert_ne!(outcome.exit_code(), 0);
    assert!(prompt.asked.borrow().is_empty());
    assert_eq!(
        fs::read(target.path().join("genonline_launcher.exe")).unwrap(),
        b"elsewhere"
    );
    assert!(entry.exists());
    assert_eq!(sandbox.shortcuts_exist(), [true, true]);
    assert_eq!(prompt.told.borrow().len(), 1);
    assert!(prompt.told.borrow()[0].1);
    fs::remove_dir(sandbox.root()).unwrap();
}

/// A running game (generals.exe or game.dat of either game) blocks with a message, and nothing is asked or removed.
#[test]
fn a_running_game_blocks_the_uninstall() {
    for game in ["generals.exe", "game.dat"] {
        let sandbox = Sandbox::installed();
        let entry = FakeEntry::present();
        let machine = FakeMachine::running(
            sandbox.aside.path(),
            vec![image(40, game, Some(Path::new(r"D:\Games\Zero Hour\x")))],
        );
        let prompt = FakePrompt::answering(Some(true));
        let outcome = perform(&interactive(), &sandbox.removal(&entry, &machine), &prompt);
        assert_eq!(outcome, Outcome::Blocked(vec![game.to_owned()]));
        assert_eq!(outcome.exit_code(), 3);
        assert!(prompt.asked.borrow().is_empty());
        assert_eq!(
            *prompt.told.borrow(),
            [(
                format!(
                    "Close the game before uninstalling Generals Online. Still running: {game}"
                ),
                true
            )]
        );
        assert!(sandbox.paths.installed_exe().exists());
        assert!(entry.exists());
        assert_eq!(sandbox.shortcuts_exist(), [true, true]);
        assert!(machine.closed.borrow().is_empty());
    }
}

/// A launcher of this install is closed by its path, while a launcher elsewhere with the same name is not, and neither are the processes to keep.
#[test]
fn the_launcher_of_this_install_is_closed_by_its_path() {
    let sandbox = Sandbox::installed();
    let entry = FakeEntry::present();
    let installed = sandbox.paths.installed_exe();
    let machine = FakeMachine::running(
        sandbox.aside.path(),
        vec![
            image(21, "genonline_launcher.exe", Some(&installed)),
            image(
                22,
                "genonline_launcher.exe",
                Some(Path::new(r"C:\Downloads\genonline_launcher.exe")),
            ),
            image(7, "genonline_launcher.exe", Some(&installed)),
            image(23, "genonline_launcher.exe", None),
        ],
    );
    let outcome = perform(
        &interactive(),
        &sandbox.removal(&entry, &machine),
        &FakePrompt::answering(Some(false)),
    );
    assert_eq!(outcome, Outcome::Removed);
    assert_eq!(*machine.closed.borrow(), [21]);
}

/// A launcher started through the other spelling of the same folder (8.3 short name or long name,
/// as Windows reports it in the process image) is still this install's launcher.
#[test]
fn the_launcher_is_found_through_short_and_long_folder_names() {
    let sandbox = Sandbox::installed();
    let entry = FakeEntry::present();
    let installed = sandbox.paths.installed_exe();
    let long_folder = fs::canonicalize(installed.parent().unwrap()).unwrap();
    // What a process image shows: no `\\?\` prefix, the folder's real (long) name.
    let long = PathBuf::from(
        long_folder
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned(),
    )
    .join(installed.file_name().unwrap());
    let machine = FakeMachine::running(
        sandbox.aside.path(),
        vec![image(31, "genonline_launcher.exe", Some(&long))],
    );
    let outcome = perform(
        &interactive(),
        &sandbox.removal(&entry, &machine),
        &FakePrompt::answering(Some(false)),
    );
    assert_eq!(outcome, Outcome::Removed);
    assert_eq!(*machine.closed.borrow(), [31]);
}

/// The installed exe that waits for the `%TEMP%` copy cannot be deleted, so it is set aside (moved out of the data root) and the uninstall succeeds.
#[cfg(windows)]
#[test]
fn an_installed_exe_in_use_is_set_aside() {
    let sandbox = Sandbox::installed();
    // A real running image at the installed exe's place: Windows' own ping.exe, copied there and
    // pinging the loopback address (it can be renamed, but not deleted, while it runs).
    let system = std::env::var_os("SystemRoot").unwrap();
    fs::copy(
        Path::new(&system).join("System32").join("PING.EXE"),
        sandbox.paths.installed_exe(),
    )
    .unwrap();
    let mut running = std::process::Command::new(sandbox.paths.installed_exe())
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // A mapped image refuses a write open, which shows that the process runs.
    let mapped = || {
        fs::OpenOptions::new()
            .write(true)
            .open(sandbox.paths.installed_exe())
            .is_err()
    };
    for _ in 0..500 {
        if mapped() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(mapped(), "the copied exe never started");
    // The loader and a virus scanner may still hold the new image without delete sharing, so the
    // test waits until the file opens for deletion as the set aside needs.
    let movable = || {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(0x7)
            .open(sandbox.paths.installed_exe())
            .is_ok()
    };
    for _ in 0..500 {
        if movable() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(movable(), "the running exe stayed locked");
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let outcome = perform(
        &interactive(),
        &sandbox.removal(&entry, &machine),
        &FakePrompt::answering(Some(true)),
    );
    let _ = running.kill();
    let _ = running.wait();
    assert_eq!(outcome, Outcome::Removed);
    assert!(!sandbox.root().exists());
    assert!(sandbox.aside.path().join("genonline_launcher.exe").exists());
}

/// Cancel changes nothing and ends with a nonzero code.
#[test]
fn cancel_changes_nothing() {
    let sandbox = Sandbox::installed();
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let prompt = FakePrompt::answering(None);
    let outcome = perform(&interactive(), &sandbox.removal(&entry, &machine), &prompt);
    assert_eq!(outcome, Outcome::Cancelled);
    assert_eq!(outcome.exit_code(), 2);
    assert!(sandbox.paths.installed_exe().exists());
    assert!(sandbox.root().join("Updates").exists());
    assert!(entry.exists());
    assert_eq!(sandbox.shortcuts_exist(), [true, true]);
    assert!(prompt.told.borrow().is_empty());
}

/// `--silent` asks and tells nothing and keeps the data, and `--silent --delete-data` removes the data root.
#[test]
fn silent_keeps_the_data_unless_delete_data() {
    let silent = uninstall::parse(&args(&["--uninstall", "--silent"])).unwrap();
    let sandbox = Sandbox::installed();
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let prompt = FakePrompt::answering(Some(true));
    let outcome = perform(&silent, &sandbox.removal(&entry, &machine), &prompt);
    assert_eq!(outcome, Outcome::Removed);
    assert!(prompt.asked.borrow().is_empty());
    assert!(prompt.told.borrow().is_empty());
    assert!(!sandbox.paths.installed_exe().exists());
    assert!(sandbox.root().join("settings.launcher.json").exists());

    let delete = uninstall::parse(&args(&["--uninstall", "--silent", "--delete-data"])).unwrap();
    let sandbox = Sandbox::installed();
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let prompt = FakePrompt::answering(Some(false));
    let outcome = perform(&delete, &sandbox.removal(&entry, &machine), &prompt);
    assert_eq!(outcome, Outcome::Removed);
    assert!(prompt.asked.borrow().is_empty());
    assert!(!sandbox.root().exists());
    sandbox.assert_untouched_outside();

    // A running game blocks a silent uninstall too, with a nonzero code and no message.
    let sandbox = Sandbox::installed();
    let machine = FakeMachine::running(sandbox.aside.path(), vec![image(5, "game.dat", None)]);
    let prompt = FakePrompt::answering(Some(true));
    let outcome = perform(&silent, &sandbox.removal(&entry, &machine), &prompt);
    assert_eq!(outcome.exit_code(), 3);
    assert!(prompt.told.borrow().is_empty());
    assert!(sandbox.paths.installed_exe().exists());
}

/// `--delete-data` without `--silent` ticks the option in the question.
#[test]
fn delete_data_ticks_the_option() {
    let args = uninstall::parse(&args(&["--uninstall", "--delete-data"])).unwrap();
    let sandbox = Sandbox::installed();
    let entry = FakeEntry::present();
    let machine = FakeMachine::idle(sandbox.aside.path());
    let prompt = FakePrompt::answering(None);
    perform(&args, &sandbox.removal(&entry, &machine), &prompt);
    assert!(prompt.asked.borrow()[0].delete_data);
}

/// A sandbox (`--data-dir`) has no entry: the uninstall removes its files and shortcuts only.
#[test]
fn a_sandbox_uninstall_touches_no_registry() {
    let sandbox = Sandbox::installed();
    assert!(uninstall::entry_store(&sandbox.paths).is_none());
    let machine = FakeMachine::idle(sandbox.aside.path());
    let unused = FakeEntry::present();
    let removal = Removal {
        entry: None,
        ..sandbox.removal(&unused, &machine)
    };
    let outcome = perform(
        &interactive(),
        &removal,
        &FakePrompt::answering(Some(false)),
    );
    assert_eq!(outcome, Outcome::Removed);
    assert_eq!(sandbox.shortcuts_exist(), [false, false]);
}

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

/// The command line of `--uninstall`.
#[test]
fn uninstall_arguments_parse() {
    assert!(uninstall::is_invocation(&args(&[
        "--data-dir",
        r"C:\s",
        "--uninstall"
    ])));
    assert!(!uninstall::is_invocation(&args(&["-win"])));
    assert_eq!(
        uninstall::parse(&args(&[
            "--uninstall",
            "--silent",
            "--delete-data",
            "--data-dir",
            r"C:\scratch",
            "--uninstall-copy",
            "42",
        ]))
        .unwrap(),
        Args {
            silent: true,
            delete_data: true,
            data_dir: Some(PathBuf::from(r"C:\scratch")),
            parent: Some(42),
        }
    );
    assert!(uninstall::parse(&args(&["--uninstall", "--data-dir", "relative"])).is_err());
    assert!(uninstall::parse(&args(&["--uninstall", "--bogus"])).is_err());
    assert!(uninstall::parse(&args(&["--uninstall", "--uninstall-copy", "x"])).is_err());
}

/// The size in the option, in the language's notation.
#[test]
fn the_option_shows_the_size_in_gigabytes() {
    let bytes = 1_288_490_189;
    assert_eq!(
        uninstall::question(Language::English, bytes, false).option,
        "Also delete downloaded game content, settings and logs (1.2 GB)"
    );
    assert!(
        uninstall::question(Language::German, bytes, false)
            .option
            .contains("1,2")
    );
}
