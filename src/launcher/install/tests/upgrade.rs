use super::fakes::*;
use crate::{
    game::legacy,
    launcher::{
        app_state::{AntiCheat, Game, ReadyItem, Session},
        install::*,
    },
    platform::shortcut::{self, Place},
    updater::helper::Job,
};
use crate::{
    launcher::app_state::Stage, settings::json::LauncherSettingsFile, text::i18n::Language,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

/// The old launchers' folders below the fixture (never the real machine).
pub(super) fn old_machine(fx: &Fixture) -> shortcut::Folders {
    let folders = shortcut::Folders::sandbox(&fx.zero_hour.parent().unwrap().join("machine"));
    for dir in [
        &folders.local_app_data,
        &folders.desktop,
        &folders.programs,
        &folders.taskbar,
        &folders.common_desktop,
        &folders.common_programs,
    ] {
        fs::create_dir_all(dir.as_ref().unwrap()).unwrap();
    }
    folders
}

impl FakeSystem {
    fn with_old_machine(mut self, folders: shortcut::Folders) -> Self {
        self.folders = folders;
        self
    }

    fn with_key(self, hive: crate::platform::registry::Hive, key: &str) -> Self {
        self.registry
            .keys
            .lock()
            .unwrap()
            .push((hive, key.to_owned()));
        self
    }

    fn rewritten(&self) -> Vec<PathBuf> {
        self.shortcuts.rewritten.lock().unwrap().clone()
    }
}

pub(super) fn upgrade(fx: &Fixture, machine: bool, anticheat: Option<AntiCheat>) -> Session {
    Session {
        stage: Stage::Ready,
        language: Language::German,
        game_directory: fx.zero_hour.to_string_lossy().into_owned(),
        zero_hour: found(&fx.zero_hour, Game::ZeroHour),
        anticheat,
        upgrade: true,
        retire_machine: machine,
        ..Session::default()
    }
}

/// A fake shell link (it holds its target as text).
pub(super) fn old_link(path: &Path, target: &Path) {
    fs::write(path, target.to_string_lossy().as_bytes()).unwrap();
}

pub(super) fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The Inno install's `GeneralsOnlineZH.exe` goes from the writable Zero Hour folder, and the game files stay.
#[test]
fn an_upgrade_removes_the_old_launcher_from_the_zero_hour_folder() {
    let fx = fixture();
    let old = fx.zero_hour.join(legacy::GAME_FOLDER_LAUNCHER);
    fs::write(&old, b"old launcher").unwrap();
    let game_files = files_in(&fx.zero_hour);

    let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &FakeSystem::accepting());

    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert!(!old.exists());
    let mut left = game_files;
    left.retain(|name| name != legacy::GAME_FOLDER_LAUNCHER);
    assert_eq!(files_in(&fx.zero_hour), left);
}

/// An upgrade only replaces the launcher, and Windows asks only for the Inno all-users pieces.
#[test]
fn an_upgrade_installs_only_the_launcher_and_asks_only_for_the_inno_pieces() {
    let fx = fixture();
    let session = upgrade(&fx, false, Some(AntiCheat::Easy));
    let plan = Plan::from_session(&session).unwrap();
    assert!(plan.upgrade);
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].item, ReadyItem::Launcher);
    assert!(plan.jobs.is_empty());
    assert!(!plan.needs_admin());
    let system = FakeSystem::accepting();
    let (outcome, events) = install(&fx, &session, &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(system.calls().is_empty());
    assert!(!events.contains(&Event::Line(0, LineState::Later)));
    assert_eq!(finished.games, [Game::ZeroHour]);

    // The Inno install: one prompt, for its all-users pieces only.
    let session = upgrade(&fx, true, Some(AntiCheat::Easy));
    let plan = Plan::from_session(&session).unwrap();
    let items: Vec<ReadyItem> = plan.steps.iter().map(|step| step.item).collect();
    assert_eq!(items, [ReadyItem::OldLauncher, ReadyItem::Launcher]);
    assert_eq!(plan.jobs, [Job::RetireOldLauncherMachine]);
    let system = FakeSystem::accepting();
    let (outcome, _) = install(&fx, &session, &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(
        system.calls(),
        [
            Call::Elevate(vec![Job::RetireOldLauncherMachine]),
            Call::Stage(Job::RetireOldLauncherMachine),
            Call::Run(Job::RetireOldLauncherMachine),
            Call::Finish,
            Call::End,
        ]
    );
}

/// The old launcher's shortcuts are rewritten in place, so a pinned icon stays pinned.
#[test]
fn an_upgrade_rewrites_the_old_launchers_own_shortcuts_in_place() {
    let fx = fixture();
    let folders = old_machine(&fx);
    let desktop = folders.desktop.clone().unwrap();
    let programs = folders.programs.clone().unwrap();
    let taskbar = folders.taskbar.clone().unwrap();
    let velopack = folders
        .local_app_data
        .as_ref()
        .unwrap()
        .join(legacy::VELOPACK_ID)
        .join("GeneralsOnline.exe");
    old_link(&desktop.join("GeneralsOnline.lnk"), &velopack);
    old_link(
        &programs.join("Zero Hour Online.lnk"),
        &fx.zero_hour.join("GeneralsOnlineZH.exe"),
    );
    // The pin the Inno install's launcher left on the taskbar (seen on a real upgrade).
    old_link(
        &taskbar.join("GeneralsOnline.lnk"),
        &fx.zero_hour.join("GeneralsOnlineZH.exe"),
    );
    let steam = desktop.join("Steam.lnk");
    old_link(&steam, Path::new(r"C:\Program Files (x86)\Steam\steam.exe"));
    let unrelated = fs::read(&steam).unwrap();
    let edge = taskbar.join("Microsoft Edge.lnk");
    old_link(
        &edge,
        Path::new(r"C:\Program Files (x86)\Microsoft\Edge\msedge.exe"),
    );
    let links = tempfile::tempdir().unwrap();
    let system = FakeSystem::accepting()
        .with_shortcuts(links.path(), None)
        .with_old_machine(folders);

    let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &system);

    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    let installed = fx.paths.installed_exe();
    let mut rewritten = system.rewritten();
    rewritten.sort();
    assert_eq!(
        rewritten,
        [
            desktop.join("GeneralsOnline.lnk"),
            programs.join("Zero Hour Online.lnk"),
            taskbar.join("GeneralsOnline.lnk"),
        ]
    );
    for link in &rewritten {
        assert_eq!(
            fs::read_to_string(link).unwrap(),
            installed.to_string_lossy(),
            "{}",
            link.display()
        );
    }
    assert_eq!(files_in(&desktop), ["GeneralsOnline.lnk", "Steam.lnk"]);
    assert_eq!(files_in(&programs), ["Zero Hour Online.lnk"]);
    assert_eq!(
        files_in(&taskbar),
        ["GeneralsOnline.lnk", "Microsoft Edge.lnk"]
    );
    assert_eq!(fs::read(&steam).unwrap(), unrelated);
    assert_eq!(
        fs::read_to_string(&edge).unwrap(),
        r"C:\Program Files (x86)\Microsoft\Edge\msedge.exe"
    );
    assert!(system.shortcuts_written().is_empty());
    assert!(files_in(links.path()).is_empty());
}

#[test]
fn an_upgrade_without_old_shortcuts_creates_none() {
    let fx = fixture();
    let folders = old_machine(&fx);
    let (desktop, programs) = (
        folders.desktop.clone().unwrap(),
        folders.programs.clone().unwrap(),
    );
    let links = tempfile::tempdir().unwrap();
    let system = FakeSystem::accepting()
        .with_shortcuts(links.path(), None)
        .with_old_machine(folders);
    let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(system.shortcuts_written().is_empty());
    assert!(system.rewritten().is_empty());
    assert!(files_in(&desktop).is_empty());
    assert!(files_in(&programs).is_empty());
    assert!(files_in(links.path()).is_empty());
    assert!(!finished.start_menu_shortcut);
}

/// The Inno all-users shortcuts become per-user ones, and without the removal job they are left alone.
#[test]
fn an_all_users_shortcut_becomes_a_per_user_one() {
    let fx = fixture();
    let folders = old_machine(&fx);
    let old = fx.zero_hour.join("GeneralsOnlineZH.exe");
    for dir in [&folders.common_desktop, &folders.common_programs] {
        old_link(&dir.as_ref().unwrap().join(legacy::INNO_SHORTCUT), &old);
    }
    let links = tempfile::tempdir().unwrap();
    let system = FakeSystem::accepting()
        .with_shortcuts(links.path(), None)
        .with_old_machine(folders.clone());
    let (outcome, _) = install(&fx, &upgrade(&fx, true, None), &system);
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(
        system.shortcuts_written(),
        [Place::Desktop, Place::StartMenu]
    );
    assert!(
        system
            .shortcut_targets()
            .iter()
            .all(|target| *target == fx.paths.installed_exe())
    );
    assert!(finished.start_menu_shortcut);
    assert!(system.rewritten().is_empty());

    // No Inno entry, no job: the all-users shortcuts are not replaced.
    let fx = fixture();
    let folders = old_machine(&fx);
    old_link(
        &folders
            .common_programs
            .as_ref()
            .unwrap()
            .join(legacy::INNO_SHORTCUT),
        &old,
    );
    let links = tempfile::tempdir().unwrap();
    let system = FakeSystem::accepting()
        .with_shortcuts(links.path(), None)
        .with_old_machine(folders);
    install(&fx, &upgrade(&fx, false, None), &system);
    assert!(system.shortcuts_written().is_empty());
}

/// The previous launcher's launcher.json, as its `SaveWindowedToLauncherJson` wrote it, keeps the windowed mode.
#[test]
fn an_upgrade_keeps_the_old_launchers_windowed_mode() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.old_launcher_json().parent().unwrap()).unwrap();
    fs::write(
        fx.paths.old_launcher_json(),
        "{\r\n  \"prefer_experiemental_client\": true,\r\n  \"windowed\": true,\r\n  \"windowed_width\": 1600,\r\n  \"windowed_height\": 900\r\n}",
    )
    .unwrap();
    let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &FakeSystem::accepting());
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    let launcher = LauncherSettingsFile::load_or_create(&fx.paths.launcher_json()).unwrap();
    assert!(
        launcher.windowed,
        "{}",
        fs::read_to_string(fx.paths.launcher_json()).unwrap()
    );
    assert_eq!(
        (launcher.resolution_width, launcher.resolution_height),
        (1600, 900)
    );
}

/// The game folder and anti-cheat choice carry over, and the old launcher.json moves at Install.
#[test]
fn an_upgrade_carries_over_the_game_folder_and_the_anticheat_choice() {
    let fx = fixture();
    fs::create_dir_all(fx.paths.old_launcher_json().parent().unwrap()).unwrap();
    fs::write(fx.paths.old_launcher_json(), r#"{"channel":"test"}"#).unwrap();
    let system = FakeSystem::accepting();
    let (outcome, _) = install(
        &fx,
        &upgrade(&fx, false, Some(AntiCheat::GeneralsOnline)),
        &system,
    );
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(finished.anticheat, Some(AntiCheat::GeneralsOnline));
    assert_eq!(finished.zero_hour.as_deref(), Some(fx.zero_hour.as_path()));
    assert_eq!(
        fx.paths.install_store().get().as_deref(),
        Some(fx.zero_hour.to_string_lossy().as_ref())
    );
    assert!(!fx.paths.old_launcher_json().exists());
    let launcher = LauncherSettingsFile::load_or_create(&fx.paths.launcher_json()).unwrap();
    assert_eq!(launcher.channel(), crate::settings::json::Channel::Test);
    assert!(fx.paths.ui_state().exists());

    // An old launcher that recorded no choice: none is written, the launcher asks later.
    let fx = fixture();
    let (outcome, _) = install(&fx, &upgrade(&fx, false, None), &FakeSystem::accepting());
    let Outcome::Finished(finished) = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(finished.anticheat, None);
}

/// A failed later write restores the old shortcuts byte for byte, and the old launcher is not retired.
#[test]
fn a_failing_upgrade_restores_the_old_shortcuts_byte_for_byte() {
    let fx = fixture();
    let folders = old_machine(&fx);
    let desktop_link = folders.desktop.as_ref().unwrap().join("GeneralsOnline.lnk");
    let velopack = folders
        .local_app_data
        .as_ref()
        .unwrap()
        .join(legacy::VELOPACK_ID);
    fs::create_dir_all(&velopack).unwrap();
    fs::write(velopack.join("Update.exe"), b"velopack").unwrap();
    old_link(&desktop_link, &velopack.join("GeneralsOnline.exe"));
    old_link(
        &folders
            .common_programs
            .as_ref()
            .unwrap()
            .join(legacy::INNO_SHORTCUT),
        &fx.zero_hour.join("GeneralsOnlineZH.exe"),
    );
    let before = fs::read(&desktop_link).unwrap();
    fs::create_dir_all(fx.paths.old_launcher_json().parent().unwrap()).unwrap();
    fs::write(fx.paths.old_launcher_json(), r#"{"channel":"test"}"#).unwrap();
    let links = tempfile::tempdir().unwrap();
    // The per-user Start menu shortcut that replaces the all-users one fails to write.
    let system = FakeSystem::accepting()
        .with_shortcuts(links.path(), Some(Place::StartMenu))
        .with_old_machine(folders)
        .with_key(
            crate::platform::registry::Hive::CurrentUser,
            &format!(r"{UNINSTALL}\{}", legacy::VELOPACK_ID),
        );

    let (outcome, _) = install(&fx, &upgrade(&fx, true, None), &system);

    assert!(matches!(outcome, Outcome::Failed { .. }), "{outcome:?}");
    assert_eq!(system.rewritten(), std::slice::from_ref(&desktop_link));
    assert_eq!(fs::read(&desktop_link).unwrap(), before);
    assert_eq!(
        fs::read_to_string(fx.paths.old_launcher_json()).unwrap(),
        r#"{"channel":"test"}"#
    );
    assert!(!fx.paths.launcher_json().exists());
    assert!(!fx.paths.installed_exe().exists());
    // The old launcher stays until an Install succeeds.
    assert!(velopack.join("Update.exe").exists());
    assert!(system.registry.has(
        crate::platform::registry::Hive::CurrentUser,
        &format!(r"{UNINSTALL}\{}", legacy::VELOPACK_ID)
    ));
}

/// The Velopack launcher folder and entry go after the launcher line, for an upgrade and a fresh install alike.
#[test]
fn the_old_velopack_launcher_is_retired_at_install() {
    for fresh in [false, true] {
        let fx = fixture();
        let folders = old_machine(&fx);
        let velopack = folders
            .local_app_data
            .as_ref()
            .unwrap()
            .join(legacy::VELOPACK_ID);
        fs::create_dir_all(&velopack).unwrap();
        fs::write(velopack.join("Update.exe"), b"velopack").unwrap();
        let key = format!(r"{UNINSTALL}\{}", legacy::VELOPACK_ID);
        let system = FakeSystem::accepting()
            .with_old_machine(folders)
            .with_key(crate::platform::registry::Hive::CurrentUser, &key);
        let session = if fresh {
            ready(&fx, AntiCheat::GeneralsOnline, true)
        } else {
            upgrade(&fx, false, None)
        };
        let (outcome, _) = install(&fx, &session, &system);
        assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
        assert!(!velopack.exists(), "fresh {fresh}");
        assert!(
            !system
                .registry
                .has(crate::platform::registry::Hive::CurrentUser, &key)
        );
    }
}

#[test]
fn a_fresh_install_creates_its_shortcuts_and_takes_over_nothing() {
    let fx = fixture();
    let folders = old_machine(&fx);
    let old = folders.desktop.as_ref().unwrap().join("Old.lnk");
    old_link(&old, &fx.zero_hour.join("GeneralsOnlineZH.exe"));
    let before = fs::read(&old).unwrap();
    let links = tempfile::tempdir().unwrap();
    let system = FakeSystem::accepting()
        .with_shortcuts(links.path(), None)
        .with_old_machine(folders);
    let session = ready(&fx, AntiCheat::GeneralsOnline, true);
    let plan = Plan::from_session(&session).unwrap();
    assert!(!plan.upgrade);
    assert_eq!(plan.anticheat, Some(AntiCheat::GeneralsOnline));
    let (outcome, _) = install(&fx, &session, &system);
    assert!(matches!(outcome, Outcome::Finished(_)), "{outcome:?}");
    assert_eq!(
        system.shortcuts_written(),
        [Place::Desktop, Place::StartMenu]
    );
    assert!(system.rewritten().is_empty());
    assert_eq!(fs::read(&old).unwrap(), before);
}
