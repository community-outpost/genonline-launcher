//! One launcher: every start ends in the one installed copy.
//!
//! The start-up role is decided from facts read from a temporary data root, and the hand-offs go
//! through a fake `unelevated::Platform`, so no process is started. Version-dependent cases use a
//! copy of the built exe re-stamped to an older or newer version. Nothing touches the real
//! `%LOCALAPPDATA%`, registry, shortcuts or game folder.

use genonline_launcher::{
    Language,
    game::paths::AppPaths,
    launcher::{
        app_state::{self, Game},
        install,
        role::{self, Facts, Next, Role},
        single_instance::{self, Instances, Owner, Start},
        uninstall::EntryStore,
    },
    platform::{
        folder_provider::FolderProvider,
        launcher_install::LauncherInstall,
        registry::Value,
        unelevated::{self, ShellError},
    },
    updater::selfupdate::{self, ReplaceArgs, ReplaceSystem, Version},
};
use std::{
    cell::{Cell, RefCell},
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

fn built_exe() -> Vec<u8> {
    fs::read(env!("CARGO_BIN_EXE_genonline_launcher")).expect("the built genonline_launcher.exe")
}

/// The built exe with its PE version (file and product) set to `version`.
fn exe_of_version(version: Version) -> Vec<u8> {
    let mut bytes = built_exe();
    // VS_FIXEDFILEINFO starts with the signature 0xFEEF04BD, followed by the struct version, the file
    // version (MS, LS) and the product version (MS, LS).
    let signature = 0xFEEF_04BDu32.to_le_bytes();
    let at = bytes
        .windows(4)
        .position(|w| w == signature)
        .expect("a version resource");
    let [a, b, c, d] = version.0.map(u32::from);
    let (ms, ls) = ((a << 16) | b, (c << 16) | d);
    for offset in [8, 16] {
        bytes[at + offset..at + offset + 4].copy_from_slice(&ms.to_le_bytes());
        bytes[at + offset + 4..at + offset + 8].copy_from_slice(&ls.to_le_bytes());
    }
    assert_eq!(selfupdate::exe_version(&bytes).unwrap(), version);
    bytes
}

fn running() -> Version {
    selfupdate::running_version()
}

fn newer() -> Version {
    let [a, b, c, d] = running().0;
    Version([a, b, c + 1, d])
}

fn older() -> Version {
    let [a, b, c, d] = running().0;
    if c > 0 {
        Version([a, b, c - 1, d])
    } else {
        Version([a, b.checked_sub(1).expect("a version above 0.0.0"), 99, d])
    }
}

/// A `--data-dir` sandbox and a downloaded copy of the launcher outside it.
struct Sandbox {
    _dir: tempfile::TempDir,
    root: PathBuf,
    paths: AppPaths,
    download: PathBuf,
}

fn sandbox() -> Sandbox {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    let paths = AppPaths::with_data_dir(&root);
    let download = dir.path().join("Downloads").join("genonline_launcher.exe");
    fs::create_dir_all(download.parent().unwrap()).unwrap();
    fs::write(&download, built_exe()).unwrap();
    Sandbox {
        _dir: dir,
        root,
        paths,
        download,
    }
}

fn install_exe(paths: &AppPaths, bytes: &[u8]) {
    fs::create_dir_all(paths.local_root()).unwrap();
    fs::write(paths.installed_exe(), bytes).unwrap();
}

/// The uninstall entry in memory (never the real registry).
#[derive(Default)]
struct FakeEntry(Mutex<Option<Vec<(String, Value)>>>);

impl FakeEntry {
    fn present() -> Self {
        Self(Mutex::new(Some(vec![(
            "DisplayName".into(),
            Value::String("Generals Online".into()),
        )])))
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

/// Real-machine paths (no `--data-dir`), redirected into a temporary folder.
struct TempFolders(PathBuf);

impl FolderProvider for TempFolders {
    fn documents(&self) -> Option<PathBuf> {
        Some(self.0.join("Documents"))
    }
    fn local_app_data(&self) -> Option<PathBuf> {
        Some(self.0.join("Local"))
    }
}

#[derive(Default)]
struct FakePlatform {
    started: RefCell<Vec<unelevated::Request>>,
    fails: bool,
}

impl unelevated::Platform for FakePlatform {
    fn is_elevated(&self) -> bool {
        false
    }
    fn spawn_plain(&self, request: &unelevated::Request) -> io::Result<()> {
        if self.fails {
            return Err(io::Error::other("blocked"));
        }
        self.started.borrow_mut().push(request.clone());
        Ok(())
    }
    fn spawn_as_shell_user(&self, _request: &unelevated::Request) -> Result<(), ShellError> {
        unreachable!("not elevated")
    }
    fn warn(&self, _message: &str) {}
}

fn facts(installed: bool, running_is_installed: bool, version: Option<Version>) -> Facts {
    Facts {
        other_build: false,
        same_build: false,
        running_is_installed,
        installed,
        installed_version: version,
        running_version: running(),
    }
}

#[test]
fn another_build_of_the_same_version_asks_but_a_newer_or_older_one_does_not() {
    let other = |version| Facts {
        other_build: true,
        ..facts(true, false, Some(version))
    };
    assert_eq!(role::decide(&other(running())), Role::OtherBuild);
    // A different version never asks: the newer one starts, the older one is replaced.
    assert_eq!(role::decide(&other(newer())), Role::StartInstalled);
    assert_eq!(role::decide(&other(older())), Role::ReplaceInstalled);
    // The installed launcher itself and a missing install never ask either.
    let itself = Facts {
        other_build: true,
        ..facts(true, true, Some(running()))
    };
    assert_eq!(role::decide(&itself), Role::Continue);
    let none = Facts {
        other_build: true,
        ..facts(false, false, None)
    };
    assert_eq!(role::decide(&none), Role::Setup);
}

#[test]
fn the_role_follows_the_installed_copy() {
    // The installed launcher itself runs as today.
    assert_eq!(
        role::decide(&facts(true, true, Some(running()))),
        Role::Continue
    );
    // Same version or newer installed: start it.
    assert_eq!(
        role::decide(&facts(true, false, Some(running()))),
        Role::StartInstalled
    );
    assert_eq!(
        role::decide(&facts(true, false, Some(newer()))),
        Role::StartInstalled
    );
    // Older installed (or unreadable): replace it like self-update.
    assert_eq!(
        role::decide(&facts(true, false, Some(older()))),
        Role::ReplaceInstalled
    );
    assert_eq!(
        role::decide(&facts(true, false, None)),
        Role::ReplaceInstalled
    );
    // Not installed: setup, also when the running exe sits where the installed one belongs.
    assert_eq!(role::decide(&facts(false, false, None)), Role::Setup);
    assert_eq!(role::decide(&facts(false, true, None)), Role::Setup);
}

#[test]
fn a_sandbox_counts_its_installed_exe_alone() {
    let sb = sandbox();
    // A real entry store that must never be read in a sandbox.
    struct Untouchable;
    impl EntryStore for Untouchable {
        fn read(&self) -> io::Result<Option<Vec<(String, Value)>>> {
            panic!("a sandbox never reads the uninstall entry")
        }
        fn write(&self, _values: &[(String, Value)]) -> io::Result<()> {
            panic!("a sandbox never writes the uninstall entry")
        }
        fn delete(&self) -> io::Result<()> {
            panic!("a sandbox never deletes the uninstall entry")
        }
    }
    let decide = || {
        role::decide(&role::facts(
            &sb.paths,
            &sb.download,
            &Untouchable,
            LauncherInstall::DataRootCopy,
        ))
    };
    assert_eq!(decide(), Role::Setup);
    // launcher-ui.json alone is not an installed launcher.
    fs::create_dir_all(sb.paths.local_root()).unwrap();
    fs::write(
        sb.paths.ui_state(),
        br#"{"schema":1,"language":"de","game":"zero_hour"}"#,
    )
    .unwrap();
    assert_eq!(decide(), Role::Setup);
    install_exe(&sb.paths, &fs::read(&sb.download).unwrap());
    assert_eq!(decide(), Role::SameBuild);
    install_exe(&sb.paths, &exe_of_version(newer()));
    assert_eq!(decide(), Role::StartInstalled);
    install_exe(&sb.paths, &exe_of_version(older()));
    assert_eq!(decide(), Role::ReplaceInstalled);
    // The installed exe itself, named by another spelling of the same file.
    let other_spelling = sb
        .paths
        .local_root()
        .join(".")
        .join(sb.paths.installed_exe().file_name().unwrap());
    assert_eq!(
        role::decide(&role::facts(
            &sb.paths,
            &other_spelling,
            &Untouchable,
            LauncherInstall::DataRootCopy,
        )),
        Role::Continue
    );
}

#[test]
fn on_the_real_layout_installed_needs_the_uninstall_entry_too() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_folders(&TempFolders(dir.path().to_path_buf()));
    let download = dir.path().join("genonline_launcher.exe");
    fs::write(&download, built_exe()).unwrap();
    install_exe(&paths, &exe_of_version(running()));
    let decide = |entry: &FakeEntry| {
        role::decide(&role::facts(
            &paths,
            &download,
            entry,
            LauncherInstall::DataRootCopy,
        ))
    };
    // The exe without the entry (an uninstall that left it, or a copy by hand): setup.
    assert_eq!(decide(&FakeEntry::default()), Role::Setup);
    let entry = FakeEntry::present();
    assert_eq!(decide(&entry), Role::SameBuild);
    // The entry without the exe: setup.
    fs::remove_file(paths.installed_exe()).unwrap();
    assert_eq!(decide(&entry), Role::Setup);
}

/// A launcher that runs in place is the installed one wherever it runs: neither a copy in the data
/// root nor the uninstall entry counts, only completed setup.
#[test]
fn a_launcher_that_runs_in_place_never_hands_off() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_folders(&TempFolders(dir.path().to_path_buf()));
    let download = dir.path().join("genonline_launcher");
    fs::write(&download, built_exe()).unwrap();
    let entry = FakeEntry::present();
    let decide = || {
        role::decide(&role::facts(
            &paths,
            &download,
            &entry,
            LauncherInstall::InPlace,
        ))
    };
    assert_eq!(decide(), Role::Setup);
    install_exe(&paths, &built_exe());
    assert_eq!(decide(), Role::Setup);
    app_state::save_ui_state(&paths.ui_state(), Language::English, Game::ZeroHour).unwrap();
    assert_eq!(decide(), Role::Continue);
}

fn args_with_data_dir(sb: &Sandbox) -> Vec<OsString> {
    vec![
        "-quickstart".into(),
        "--data-dir".into(),
        sb.root.as_os_str().to_owned(),
    ]
}

#[test]
fn a_same_or_newer_installed_copy_is_started_with_the_same_arguments() {
    let sb = sandbox();
    install_exe(&sb.paths, &exe_of_version(newer()));
    let platform = FakePlatform::default();
    let released = Cell::new(false);
    let args = args_with_data_dir(&sb);
    let next = role::act(
        Role::StartInstalled,
        &sb.paths,
        &sb.download,
        &args,
        &platform,
        &|| released.set(true),
    );
    assert_eq!(next, Next::Exit);
    assert!(
        released.get(),
        "the single-instance claim is released first"
    );
    let started = platform.started.borrow();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].program, sb.paths.installed_exe());
    assert_eq!(started[0].args, args);
    assert_eq!(
        started[0].working_dir.as_deref(),
        Some(sb.paths.local_root())
    );
    // Nothing was staged or replaced.
    assert_eq!(
        selfupdate::exe_version(&fs::read(sb.paths.installed_exe()).unwrap()).unwrap(),
        newer()
    );
    assert!(!sb.paths.temp_root().exists());
}

#[test]
fn a_failed_start_runs_this_copy_instead() {
    let sb = sandbox();
    install_exe(&sb.paths, &exe_of_version(running()));
    let platform = FakePlatform {
        fails: true,
        ..FakePlatform::default()
    };
    let next = role::act(
        Role::StartInstalled,
        &sb.paths,
        &sb.download,
        &[],
        &platform,
        &|| {},
    );
    assert_eq!(next, Next::Run { installed: true });
}

/// A launcher that cannot resolve its own path (an empty or vanished path) counts as the
/// installed copy and runs: it never hands off, so it can never start itself over and over.
#[test]
fn an_unknown_running_path_never_hands_off() {
    let sb = sandbox();
    install_exe(&sb.paths, &exe_of_version(running()));
    struct NeverRead;
    impl EntryStore for NeverRead {
        fn read(&self) -> io::Result<Option<Vec<(String, Value)>>> {
            panic!("a sandbox never reads the uninstall entry")
        }
        fn write(&self, _values: &[(String, Value)]) -> io::Result<()> {
            panic!("a sandbox never writes the uninstall entry")
        }
        fn delete(&self) -> io::Result<()> {
            panic!("a sandbox never deletes the uninstall entry")
        }
    }
    for unknown in [PathBuf::new(), sb.paths.local_root().join("gone.exe")] {
        assert_eq!(
            role::decide(&role::facts(
                &sb.paths,
                &unknown,
                &NeverRead,
                LauncherInstall::DataRootCopy,
            )),
            Role::Continue,
            "{}",
            unknown.display()
        );
    }
}

/// A replacing copy that could not be started never ran: the failure written for it before the
/// start is taken back, so the installed launcher still offers that version itself.
#[test]
fn a_replacing_copy_that_never_started_leaves_no_failed_update() {
    let sb = sandbox();
    install_exe(&sb.paths, &exe_of_version(older()));
    let platform = FakePlatform {
        fails: true,
        ..FakePlatform::default()
    };
    let next = role::act(
        Role::ReplaceInstalled,
        &sb.paths,
        &sb.download,
        &[],
        &platform,
        &|| {},
    );
    assert_eq!(next, Next::Run { installed: true });
    assert_eq!(selfupdate::take_last_result(&sb.paths), None);
}

#[test]
fn setup_and_the_installed_copy_start_nothing() {
    let sb = sandbox();
    let platform = FakePlatform::default();
    assert_eq!(
        role::act(Role::Setup, &sb.paths, &sb.download, &[], &platform, &|| {}),
        Next::Run { installed: false }
    );
    assert_eq!(
        role::act(
            Role::Continue,
            &sb.paths,
            &sb.download,
            &[],
            &platform,
            &|| {}
        ),
        Next::Run { installed: true }
    );
    assert!(platform.started.borrow().is_empty());
}

/// Stands in for the replacing copy's machine, which waits for and starts nothing and writes no registry.
#[derive(Default)]
struct FakeReplace {
    started: RefCell<Vec<(PathBuf, Vec<OsString>)>>,
}

impl ReplaceSystem for FakeReplace {
    fn wait_for_exit(&self, _pid: u32, _timeout: Duration) -> io::Result<()> {
        Ok(())
    }
    fn start_launcher(&self, exe: &Path, args: &[OsString], _dir: &Path) -> io::Result<()> {
        self.started
            .borrow_mut()
            .push((exe.to_path_buf(), args.to_vec()));
        Ok(())
    }
    fn entry(&self, _paths: &AppPaths) -> Option<Box<dyn EntryStore>> {
        None
    }
}

#[test]
fn an_older_installed_copy_is_replaced_through_the_self_update_path() {
    let sb = sandbox();
    install_exe(&sb.paths, &exe_of_version(older()));
    let platform = FakePlatform::default();
    let next = role::act(
        Role::ReplaceInstalled,
        &sb.paths,
        &sb.download,
        &args_with_data_dir(&sb),
        &platform,
        &|| {},
    );
    assert_eq!(next, Next::Exit);
    // Staged into genonline-launcher-<running version>\ in the temp root and started as the
    // replacing copy.
    let staged = selfupdate::staged_exe(&sb.paths, running());
    assert_eq!(fs::read(&staged).unwrap(), built_exe());
    let started = platform.started.borrow();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].program, staged);
    assert_eq!(
        started[0].args,
        selfupdate::replace_args(std::process::id(), Some(&sb.root))
    );
    // A copy that never reports still counts as a failed update (record_attempt).
    let recorded = selfupdate::take_last_result(&sb.paths).unwrap();
    assert_eq!(recorded.version, running().short());
    assert!(!recorded.ok);

    // The replacing copy (`selfupdate::replace`) puts it in place and starts it.
    let system = FakeReplace::default();
    let code = selfupdate::replace(
        &ReplaceArgs {
            parent_pid: std::process::id(),
            data_dir: Some(sb.root.clone()),
        },
        &sb.paths,
        &staged,
        &system,
    );
    assert_eq!(code, 0);
    assert_eq!(fs::read(sb.paths.installed_exe()).unwrap(), built_exe());
    assert!(selfupdate::take_last_result(&sb.paths).unwrap().ok);
    assert_eq!(
        *system.started.borrow(),
        [(
            sb.paths.installed_exe(),
            vec![OsString::from("--data-dir"), sb.root.as_os_str().to_owned()]
        )]
    );
}

#[test]
fn setup_keeps_a_newer_installed_launcher() {
    let sb = sandbox();
    assert_eq!(install::newer_installed(&sb.paths), None);
    install_exe(&sb.paths, &exe_of_version(running()));
    assert_eq!(install::newer_installed(&sb.paths), None);
    install_exe(&sb.paths, &exe_of_version(older()));
    assert_eq!(install::newer_installed(&sb.paths), None);
    install_exe(&sb.paths, &exe_of_version(newer()));
    assert_eq!(install::newer_installed(&sb.paths), Some(newer()));
}

#[test]
fn an_interrupted_replace_puts_the_old_exe_back() {
    let sb = sandbox();
    fs::create_dir_all(sb.paths.local_root()).unwrap();
    fs::write(sb.paths.replaced_exe(), b"the installed launcher").unwrap();
    selfupdate::clean_up(&sb.paths);
    assert_eq!(
        fs::read(sb.paths.installed_exe()).unwrap(),
        b"the installed launcher"
    );
    assert!(!sb.paths.replaced_exe().exists());
}

#[test]
fn a_finished_replace_still_deletes_the_old_exe() {
    let sb = sandbox();
    install_exe(&sb.paths, b"new launcher");
    fs::write(sb.paths.replaced_exe(), b"old launcher").unwrap();
    selfupdate::clean_up(&sb.paths);
    assert_eq!(fs::read(sb.paths.installed_exe()).unwrap(), b"new launcher");
    assert!(!sb.paths.replaced_exe().exists());
}

#[test]
fn the_instance_name_is_stable_per_data_root() {
    let a = Path::new(r"C:\Users\Player\AppData\Local\GeneralsOnline");
    let b = Path::new(r"D:\Sandbox\LocalAppData\GeneralsOnline");
    let name = single_instance::instance_name(a);
    assert_eq!(name, single_instance::instance_name(a));
    assert!(
        name.starts_with(r"Local\GeneralsOnline.Launcher."),
        "{name}"
    );
    // Windows paths ignore case.
    assert_eq!(
        name,
        single_instance::instance_name(Path::new(r"c:\users\player\appdata\local\generalsonline"))
    );
    assert_ne!(name, single_instance::instance_name(b));
    // Two sandboxes on disk get two names, and one sandbox always gets the same name.
    let one = sandbox();
    let two = sandbox();
    let key =
        |sb: &Sandbox| single_instance::instance_name(&single_instance::data_root_key(&sb.paths));
    assert_eq!(key(&one), key(&one));
    assert_ne!(key(&one), key(&two));
}

#[test]
fn the_owner_record_round_trips() {
    let owner = Owner {
        pid: 4242,
        created: 133_000_000_000_000_000,
    };
    assert_eq!(Owner::parse(&owner.format()), Some(owner));
    assert_eq!(Owner::parse(""), None);
    assert_eq!(Owner::parse("0 5"), None);
    assert_eq!(Owner::parse("12 x"), None);
    assert_eq!(Owner::parse("12 5 7"), None);
}

/// A scripted holder whose mutex frees after `frees_after` waits and which shows a window after `window_after` looks, never when `None`.
struct FakeInstances {
    frees_after: Option<u32>,
    window_after: Option<u32>,
    waits: Cell<u32>,
    looks: Cell<u32>,
}

impl FakeInstances {
    fn new(frees_after: Option<u32>, window_after: Option<u32>) -> Self {
        Self {
            frees_after,
            window_after,
            waits: Cell::new(0),
            looks: Cell::new(0),
        }
    }
}

impl Instances for FakeInstances {
    type Guard = &'static str;
    fn try_claim(&self, _wait: Duration) -> io::Result<Option<&'static str>> {
        let waits = self.waits.get();
        self.waits.set(waits + 1);
        Ok(self.frees_after.filter(|n| waits >= *n).map(|_| "guard"))
    }
    fn holder(&self) -> Option<Owner> {
        Some(Owner { pid: 7, created: 1 })
    }
    fn activate(&self, owner: Owner) -> bool {
        assert_eq!(owner.pid, 7);
        let looks = self.looks.get();
        self.looks.set(looks + 1);
        self.window_after.is_some_and(|n| looks >= n)
    }
}

#[test]
fn a_free_data_root_is_claimed_at_once() {
    let system = FakeInstances::new(Some(0), Some(0));
    assert_eq!(
        single_instance::start(&system, 50).unwrap(),
        Start::First("guard")
    );
    assert_eq!(system.looks.get(), 0);
}

#[test]
fn a_running_launcher_is_brought_forward() {
    let system = FakeInstances::new(None, Some(0));
    assert_eq!(
        single_instance::start(&system, 50).unwrap(),
        Start::Activated
    );
    assert_eq!(system.waits.get(), 1, "no waiting when the window is there");
}

#[test]
fn a_copy_started_by_a_hand_off_waits_for_the_exiting_one() {
    // The starting copy never shows a window and exits: the started copy becomes the launcher.
    let system = FakeInstances::new(Some(5), None);
    assert_eq!(
        single_instance::start(&system, 50).unwrap(),
        Start::First("guard")
    );
    assert_eq!(system.waits.get(), 6);
}

#[test]
fn the_wait_for_a_holder_without_a_window_is_bounded() {
    let system = FakeInstances::new(None, None);
    assert_eq!(single_instance::start(&system, 50).unwrap(), Start::Busy);
    assert_eq!(system.waits.get(), 51);
}

#[cfg(windows)]
#[test]
fn the_named_mutex_admits_one_owner_at_a_time() {
    let name = format!(
        r"Local\GeneralsOnline.Launcher.test-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
    );
    let (claimed, release) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
    let owner_name = name.clone();
    let owner = std::thread::spawn(move || {
        let guard = single_instance::try_claim_named(&owner_name, Duration::ZERO)
            .unwrap()
            .expect("the first claim owns it");
        claimed.0.send(()).unwrap();
        release.1.recv().unwrap();
        drop(guard);
    });
    claimed.1.recv().unwrap();
    assert!(
        single_instance::try_claim_named(&name, Duration::ZERO)
            .unwrap()
            .is_none(),
        "a second claim is refused while the first holds it"
    );
    release.0.send(()).unwrap();
    owner.join().unwrap();
    assert!(
        single_instance::try_claim_named(&name, Duration::from_secs(1))
            .unwrap()
            .is_some(),
        "free again once released"
    );
}

#[test]
fn an_identical_download_notices_then_hands_off_without_replacing() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::from_folders(&TempFolders(dir.path().to_path_buf()));
    let download = dir.path().join("genonline_setup.exe");
    fs::write(&download, built_exe()).unwrap();
    install_exe(&paths, &built_exe());
    let entry = FakeEntry::present();
    let decide = |running: &Path| {
        role::decide(&role::facts(
            &paths,
            running,
            &entry,
            LauncherInstall::DataRootCopy,
        ))
    };
    let selected = decide(&download);
    assert_eq!(selected, Role::SameBuild);
    assert_eq!(decide(&paths.installed_exe()), Role::Continue);
    let platform = FakePlatform::default();
    let args = [OsString::from("--game"), OsString::from("zerohour")];
    assert_eq!(
        role::act(selected, &paths, &download, &args, &platform, &|| {}),
        Next::Exit
    );
    let started = platform.started.borrow();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].program, paths.installed_exe());
    assert_eq!(started[0].args, args);
    assert_eq!(fs::read(paths.installed_exe()).unwrap(), built_exe());
    assert!(!selfupdate::staged_exe(&paths, running()).exists());
}
