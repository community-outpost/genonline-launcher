//! Fakes shared by the tests of the process submodules.

use super::{
    names::GameProcess,
    options::LaunchOptions,
    plan::LaunchPlan,
    spawn::{GameChild, Spawner},
    table::ProcessTable,
};
use std::{
    cell::RefCell,
    ffi::OsString,
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

pub(super) fn opts() -> LaunchOptions {
    LaunchOptions {
        windowed: false,
        width: 1920,
        height: 1080,
    }
}

pub(super) struct FakeTable(pub(super) Arc<Mutex<Vec<&'static str>>>);

impl ProcessTable for FakeTable {
    fn processes(&self) -> io::Result<Vec<GameProcess>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, n)| GameProcess {
                name: (*n).into(),
                pid: 100 + i as u32,
            })
            .collect())
    }
}

pub(super) struct FailingTable;
impl ProcessTable for FailingTable {
    fn processes(&self) -> io::Result<Vec<GameProcess>> {
        Err(io::Error::other("denied"))
    }
}

pub(super) struct FakeChild(pub(super) Arc<AtomicBool>);
impl GameChild for FakeChild {
    fn has_exited(&mut self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

pub(super) struct FakeSpawner {
    pub(super) exited: Arc<AtomicBool>,
    pub(super) spawned: RefCell<Vec<LaunchPlan>>,
    pub(super) fail: bool,
}
impl Spawner for FakeSpawner {
    fn spawn(&self, plan: &LaunchPlan) -> io::Result<Box<dyn GameChild>> {
        if self.fail {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "no"));
        }
        self.spawned.borrow_mut().push(plan.clone());
        Ok(Box::new(FakeChild(self.exited.clone())))
    }
}

pub(super) fn sample_plan() -> LaunchPlan {
    LaunchPlan {
        exe_name: "genonline_zerohour.exe".into(),
        exe_path: PathBuf::from("C:\\x\\a.exe"),
        working_dir: PathBuf::from("C:\\x"),
        args: vec![],
        easy_anticheat: false,
        eac_unavailable: false,
        offline: false,
        windowed: false,
        relaunch: false,
    }
}
