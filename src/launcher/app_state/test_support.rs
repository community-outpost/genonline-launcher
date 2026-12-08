use super::{AntiCheat, Game, ReadyItem, ReadyStep, Session, Stage};
use crate::{
    game::{
        detect::{self, Origin},
        paths::AppPaths,
    },
    settings::config::UpdaterSettings,
};
use std::{fs, path::Path};

pub(super) fn sandbox() -> (tempfile::TempDir, AppPaths) {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(dir.path());
    (dir, paths)
}

pub(super) fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

pub(super) fn game() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Generals.exe"), "inert test fixture").unwrap();
    fs::write(dir.path().join("W3DZH.big"), "inert test fixture").unwrap();
    dir
}

pub(super) fn updater() -> UpdaterSettings {
    UpdaterSettings::load_validated().unwrap()
}

pub(super) fn generals() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("generals.exe"), "inert test fixture").unwrap();
    for name in crate::game::detect::GENERALS_DATA_FILES {
        fs::write(dir.path().join(name), "inert test fixture").unwrap();
    }
    dir
}

pub(super) fn candidate(path: &Path, origin: Origin, game: Game) -> detect::Candidate {
    detect::Candidate {
        path: path.to_path_buf(),
        origin,
        game,
    }
}

/// A fresh setup that has accepted the License Agreement: the next Next leads to Games.
pub(super) fn fresh() -> Session {
    Session {
        stage: Stage::Agreement,
        agreement_accepted: true,
        ..Session::default()
    }
}

pub(super) fn at_games() -> Session {
    let mut s = fresh();
    s.advance().unwrap();
    s
}

pub(super) fn past_anticheat(s: &mut Session) {
    assert_eq!(s.stage, Stage::AntiCheat);
    s.set_anticheat(AntiCheat::Easy);
    s.advance().unwrap();
    assert_eq!(s.stage, Stage::Ready);
}

pub(super) fn step(item: ReadyItem, admin: bool, done: bool) -> ReadyStep {
    ReadyStep { item, admin, done }
}

pub(super) fn launcher_json(paths: &AppPaths) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(paths.launcher_json()).unwrap()).unwrap()
}

pub(super) fn client_json(paths: &AppPaths) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(paths.client_json()).unwrap()).unwrap()
}

/// An upgrade from the Inno install, with the old launcher's folder.
pub(super) fn upgrade(zh: &Path, machine: bool) -> Session {
    Session {
        game_directory: zh.to_string_lossy().into_owned(),
        upgrade: true,
        retire_machine: machine,
        anticheat: Some(AntiCheat::GeneralsOnline),
        ..Session::default()
    }
}
