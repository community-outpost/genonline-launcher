//! One "check" end to end: pick the install, scan, analyze (gen-ini-check `app.rs`).

use std::fmt;
use std::path::PathBuf;

use crate::inicheck::analysis::{Report, analyze};
use crate::inicheck::install;
use crate::inicheck::scan::{Fallback, ScanOptions, scan};

#[derive(Debug, Clone, Default)]
pub struct CheckRequest {
    pub game_dir: Option<PathBuf>,
    pub user_data: Option<PathBuf>,
    pub mod_path: Option<PathBuf>,
    pub disable_patch_arg: bool,
    /// Where the Generals fallback folder comes from; the default reads the registry like
    /// the game does (tests pass [`Fallback::None`] so they never read the machine).
    pub fallback: Fallback,
}

#[derive(Debug, Clone)]
pub struct CheckOutcome {
    pub report: Report,
    pub game_dir: PathBuf,
    /// Other folders whose files may be moved (Generals folder, user data).
    pub extra_roots: Vec<PathBuf>,
}

/// Why a check could not run.
#[derive(Debug, Clone)]
pub enum CheckError {
    /// No Zero Hour install was found, or the given folder is not one.
    NoInstall(String),
    /// The folder is a Zero Hour install, but GeneralsOnline is not set up.
    NoGeneralsOnline(PathBuf),
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckError::NoInstall(m) => f.write_str(m),
            CheckError::NoGeneralsOnline(dir) => write!(
                f,
                "GeneralsOnline isn't installed in this Zero Hour folder ({}).",
                dir.display()
            ),
        }
    }
}

impl std::error::Error for CheckError {}

/// Resolves which Zero Hour folder to check, and how it was found.
pub fn resolve_install(req: &CheckRequest) -> Result<(PathBuf, String), CheckError> {
    if let Some(dir) = &req.game_dir {
        if !dir.is_dir() {
            return Err(CheckError::NoInstall(format!(
                "The folder doesn't exist: {}",
                dir.display()
            )));
        }
        if !install::looks_like_install(dir) {
            return Err(CheckError::NoInstall(format!(
                "{} doesn't look like a Zero Hour folder (INIZH.big is missing).",
                dir.display()
            )));
        }
        return Ok((dir.clone(), "folder given on the command line".into()));
    }
    let Some(first) = install::discover().into_iter().next() else {
        return Err(CheckError::NoInstall(
            "No Zero Hour install was found (registry and Steam). Choose your Zero Hour folder."
                .into(),
        ));
    };
    Ok((first.dir, first.origin))
}

pub fn run_check(req: &CheckRequest) -> Result<CheckOutcome, CheckError> {
    let (dir, _origin) = resolve_install(req)?;
    let user_data = req.user_data.clone().or_else(install::user_data_dir);
    let go = user_data
        .as_deref()
        .map(|u| install::generals_online_info(&dir, u));
    if !go.as_ref().is_some_and(|g| g.installed) {
        return Err(CheckError::NoGeneralsOnline(dir));
    }
    let s = scan(ScanOptions {
        game_dir: dir.clone(),
        user_data,
        fallback: req.fallback.clone(),
        mod_path: req.mod_path.clone(),
        disable_patch_arg: req.disable_patch_arg,
    });
    let report = analyze(&s);
    let mut extra_roots: Vec<PathBuf> = s.generals_root.iter().cloned().collect();
    extra_roots.extend(s.user_data.iter().cloned());
    Ok(CheckOutcome {
        report,
        game_dir: dir,
        extra_roots,
    })
}

/// All movable culprit files of a report (deduplicated, in culprit order).
pub fn movable_files(report: &Report) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for c in &report.culprits {
        for m in &c.movable {
            if !out.contains(m) {
                out.push(m.clone());
            }
        }
    }
    out
}

/// Names of running game processes for this install (moving is refused then).
pub fn running_game(outcome: &CheckOutcome) -> Vec<String> {
    let mut dirs: Vec<&std::path::Path> = vec![outcome.game_dir.as_path()];
    dirs.extend(outcome.extra_roots.iter().map(|p| p.as_path()));
    install::game_running(&dirs)
}
