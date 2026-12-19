use super::fakes::*;
use crate::{
    game::paths::{AppPaths, installed_exe_name},
    launcher::{app_state::AntiCheat, install::*, uninstall as uninstall_entry},
    platform::{registry::Value, shortcut::Place},
    updater::selfupdate::Version,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

fn data_root_files(fx: &Fixture) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(fx.paths.local_root())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// The shortcuts start the installed copy, not the downloaded one.
#[test]
fn install_copies_the_launcher_and_the_shortcuts_start_the_installed_copy() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    let installed = fx.paths.installed_exe();
    assert_eq!(fs::read(&installed).unwrap(), b"new launcher");
    assert_eq!(system.shortcut_targets(), [installed.clone(), installed]);
    assert!(!fx.paths.replaced_exe().exists());
    assert_eq!(
        data_root_files(&fx),
        [
            installed_exe_name().as_str(),
            "settings.client.json",
            "settings.launcher.json"
        ]
    );
}

/// A launcher that runs in place stays where it is: nothing is copied into the data root, no entry
/// is written, and the shortcuts start the running launcher.
#[test]
fn a_launcher_in_place_copies_nothing_and_writes_no_uninstall_entry() {
    let fx = fixture();
    let kept_by_player = tempfile::tempdir().unwrap();
    let running = kept_by_player.path().join(installed_exe_name());
    fs::write(&running, b"new launcher").unwrap();
    let system = FakeSystem::accepting().in_place().running_from(&running);
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert!(!fx.paths.installed_exe().exists());
    assert_eq!(system.entry_values(), None);
    assert_eq!(system.shortcut_targets(), [running.clone(), running]);
    assert_eq!(
        data_root_files(&fx),
        ["settings.client.json", "settings.launcher.json"]
    );
}

/// An older installed copy is renamed to `.old`, which is removed once the line succeeded.
#[test]
fn an_older_installed_copy_is_replaced() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.local_root()).unwrap();
    fs::write(fx.paths.installed_exe(), b"old launcher").unwrap();
    fs::write(fx.paths.replaced_exe(), b"older launcher").unwrap();
    let system = FakeSystem::accepting();
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(fs::read(fx.paths.installed_exe()).unwrap(), b"new launcher");
    assert!(!fx.paths.replaced_exe().exists());
}

/// The installed copy running setup again is not copied over itself.
#[test]
fn the_installed_copy_is_not_copied_over_itself() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.local_root()).unwrap();
    fs::write(fx.paths.installed_exe(), b"installed launcher").unwrap();
    let system = FakeSystem::accepting().running_from(&fx.paths.installed_exe());
    // Held open without delete sharing: any rename or replacement of it would fail.
    #[cfg(windows)]
    let _held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ
            .open(fx.paths.installed_exe())
            .unwrap()
    };
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(
        fs::read(fx.paths.installed_exe()).unwrap(),
        b"installed launcher"
    );
    assert!(!fx.paths.replaced_exe().exists());
    assert_eq!(
        system.shortcut_targets(),
        [fx.paths.installed_exe(), fx.paths.installed_exe()]
    );
}

/// The Apps & features entry names the installed copy.
#[test]
fn the_uninstall_entry_names_the_installed_copy() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    let exe = fx.paths.installed_exe().to_string_lossy().into_owned();
    let text = |name: &str, value: &str| (name.to_owned(), Value::String(value.to_owned()));
    assert_eq!(
        system.entry_values().unwrap(),
        vec![
            text("DisplayName", "Generals Online"),
            text("DisplayVersion", env!("CARGO_PKG_VERSION")),
            text("Publisher", "Generals Online"),
            text("DisplayIcon", &exe),
            text("InstallLocation", &fx.paths.local_root().to_string_lossy()),
            // "new launcher" is 12 bytes: one KB, rounded up.
            ("EstimatedSize".to_owned(), Value::Dword(1)),
            text("UninstallString", &format!("\"{exe}\" --uninstall")),
            text(
                "QuietUninstallString",
                &format!("\"{exe}\" --uninstall --silent")
            ),
            ("NoModify".to_owned(), Value::Dword(1)),
            ("NoRepair".to_owned(), Value::Dword(1)),
        ]
    );
}

/// A `--data-dir` sandbox has no entry store and writes no entry (L27).
#[test]
fn a_sandbox_writes_no_uninstall_entry() {
    struct Folders(PathBuf);
    impl crate::platform::folder_provider::FolderProvider for Folders {
        fn documents(&self) -> Option<PathBuf> {
            Some(self.0.join("Documents"))
        }
        fn local_app_data(&self) -> Option<PathBuf> {
            Some(self.0.join("Local"))
        }
    }
    let fx = fixture();
    assert!(uninstall_entry::entry_store(&fx.paths).is_none());
    // Only built, never used: the real store writes the real registry.
    let real = AppPaths::from_folders(&Folders(fx.paths.local_root().to_path_buf()));
    assert!(uninstall_entry::entry_store(&real).is_some());
    let system = FakeSystem::accepting().with_entry(None);
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(fs::read(fx.paths.installed_exe()).unwrap(), b"new launcher");
}

/// A newer installed launcher is kept and not copied over, since setup never downgrades.
#[test]
fn a_newer_installed_launcher_is_kept() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.local_root()).unwrap();
    fs::write(fx.paths.installed_exe(), b"newer launcher").unwrap();
    let mut system = FakeSystem::accepting();
    system.newer_installed = Some(Version([9, 0, 1, 0]));
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(
        fs::read(fx.paths.installed_exe()).unwrap(),
        b"newer launcher"
    );
    assert!(!fx.paths.replaced_exe().exists());
    assert_eq!(
        system.shortcut_targets(),
        [fx.paths.installed_exe(), fx.paths.installed_exe()]
    );
    let values = system.entry_values().unwrap();
    assert!(
        values.contains(&(
            "DisplayVersion".to_owned(),
            Value::String("9.0.1".to_owned())
        )),
        "{values:?}"
    );
    assert!(values.contains(&(
        "DisplayIcon".to_owned(),
        Value::String(fx.paths.installed_exe().to_string_lossy().into_owned())
    )));
}

/// An existing entry keeps its version when a newer installed launcher is kept.
#[test]
fn a_kept_launcher_leaves_the_entry_version_unchanged() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.local_root()).unwrap();
    fs::write(fx.paths.installed_exe(), b"newer launcher").unwrap();
    let before = vec![(
        "DisplayVersion".to_owned(),
        Value::String("9.0.1".to_owned()),
    )];
    let mut system = FakeSystem::accepting().with_entry(Some(FakeEntry::holding(before.clone())));
    system.newer_installed = Some(Version([9, 0, 2, 0]));
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    let values = system.entry_values().unwrap();
    assert!(values.contains(&before[0]), "{values:?}");
    assert_eq!(
        fs::read(fx.paths.installed_exe()).unwrap(),
        b"newer launcher"
    );
}

/// A failed later write leaves no installed copy and no entry behind.
#[test]
fn a_failing_shortcut_removes_the_new_copy_and_entry() {
    let fx = fixture();
    let links = tempfile::tempdir().unwrap();
    let system = FakeSystem::accepting().with_shortcuts(links.path(), Some(Place::StartMenu));
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
    assert_eq!(system.entry_values(), None);
    assert!(!fx.paths.installed_exe().exists());
    assert!(!fx.paths.replaced_exe().exists());
    assert!(
        data_root_files(&fx).is_empty(),
        "{:?}",
        data_root_files(&fx)
    );
    assert_eq!(fx.paths.install_store().get(), None);
}

/// A failed later write puts back the installed copy and entry from before.
#[test]
fn a_failing_shortcut_restores_the_previous_copy_and_entry() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.local_root()).unwrap();
    fs::write(fx.paths.installed_exe(), b"old launcher").unwrap();
    let before = vec![
        (
            "DisplayName".to_owned(),
            Value::String("Generals Online".into()),
        ),
        ("DisplayVersion".to_owned(), Value::String("1.0.0".into())),
    ];
    let links = tempfile::tempdir().unwrap();
    let system = FakeSystem::accepting()
        .with_shortcuts(links.path(), Some(Place::StartMenu))
        .with_entry(Some(FakeEntry::holding(before.clone())));
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
    assert_eq!(system.entry_values(), Some(before));
    assert_eq!(fs::read(fx.paths.installed_exe()).unwrap(), b"old launcher");
    assert!(!fx.paths.replaced_exe().exists());
    assert_eq!(data_root_files(&fx), [installed_exe_name()]);
}

/// Records what would be started instead of starting it.
#[derive(Default)]
struct FakePlatform {
    started: Mutex<Vec<crate::platform::unelevated::Request>>,
    fails: bool,
}

impl crate::platform::unelevated::Platform for FakePlatform {
    fn is_elevated(&self) -> bool {
        false
    }
    fn spawn_plain(&self, request: &crate::platform::unelevated::Request) -> io::Result<()> {
        if self.fails {
            return Err(io::Error::other("no such file"));
        }
        self.started.lock().unwrap().push(request.clone());
        Ok(())
    }
    fn spawn_as_shell_user(
        &self,
        _request: &crate::platform::unelevated::Request,
    ) -> Result<(), crate::platform::unelevated::ShellError> {
        unreachable!("not elevated")
    }
    fn warn(&self, _message: &str) {}
}

/// A downloaded copy starts the installed copy unelevated and then closes.
#[test]
fn finished_in_a_downloaded_copy_starts_the_installed_copy() {
    let fx = fixture();
    let system = FakeSystem::accepting();
    let (outcome, _) = install(&fx, &ready(&fx, AntiCheat::Easy, true), &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    let platform = FakePlatform::default();
    let opening = open_installed(&fx.paths, &system.running_exe(), &platform);
    assert_eq!(opening, Opening::Started);
    assert_eq!(
        *platform.started.lock().unwrap(),
        [crate::platform::unelevated::Request {
            program: fx.paths.installed_exe(),
            args: vec![
                "--data-dir".into(),
                fx.paths.override_root().unwrap().as_os_str().to_owned(),
            ],
            working_dir: Some(fx.paths.local_root().to_path_buf()),
        }]
    );
    // A copy that cannot be started: the home opens in this process.
    let failing = FakePlatform {
        fails: true,
        ..FakePlatform::default()
    };
    assert_eq!(
        open_installed(&fx.paths, &system.running_exe(), &failing),
        Opening::InProcess
    );
}

/// The installed copy itself, or no installed copy at all, opens the home in this process and starts nothing.
#[test]
fn finished_in_the_installed_copy_opens_the_home_in_this_process() {
    let fx = fixture();
    let platform = FakePlatform::default();
    assert_eq!(
        open_installed(
            &fx.paths,
            Path::new(r"C:\Downloads\genonline_launcher.exe"),
            &platform
        ),
        Opening::InProcess
    );
    fs::create_dir_all(fx.paths.local_root()).unwrap();
    fs::write(fx.paths.installed_exe(), b"installed launcher").unwrap();
    assert_eq!(
        open_installed(&fx.paths, &fx.paths.installed_exe(), &platform),
        Opening::InProcess
    );
    assert!(platform.started.lock().unwrap().is_empty());
}
