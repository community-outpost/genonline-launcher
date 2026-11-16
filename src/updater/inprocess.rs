//! Game updates the launcher applies itself, unelevated (LAUNCHER_LIFECYCLE §4, audit H2).
//!
//! An update or Repair runs in the launcher's own process, with no UAC prompt, only when every
//! fact speaks for it ([`route`]): the game folder and the Documents data folder are writable by
//! this user (probed for real by creating and removing a file, [`probe_folder`]), neither is or
//! passes through a file-system link, nothing in the run needs an administrator (no Easy
//! Anti-Cheat service install, no Visual C++ runtime install, no folder access grant, no old Inno
//! pieces to retire: the helper's [`Job`]s) and a `--data-dir` sandbox keeps everything inside
//! it. Any doubt (a probe error, a link, a job, a sandbox mismatch) keeps the elevated helper.
//!
//! The apply is the helper's own ([`helper::apply_request`]: `apply::apply_staged_with` with the
//! same update lock, write-ahead journal, rollback, inventory and version marker written last),
//! so an apply cut short by a killed launcher leaves the same journal a killed helper leaves and
//! the next start recovers it the same way (`helper::recover_in_process`).

use super::{
    AREA, UpdateError,
    apply::{ApplyFailure, ApplyRequest, EacInstaller},
    helper::{self, Job},
    result::UpdateResult,
};
use crate::{config::UpdaterSettings, fsutil, log, paths::AppPaths};
use std::{fs, io, path::Path};

/// What a folder probe found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// A file could be created and removed again.
    Writable,
    /// Creating a file was refused.
    NotWritable,
    /// Missing, a link (or below one), or the probe failed otherwise.
    Unknown,
}

/// The facts the route is decided on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub game: Access,
    pub documents: Access,
    /// The administrator jobs this run would need ([`jobs`]).
    pub jobs: Vec<Job>,
    /// A `--data-dir` sandbox whose Documents data or staging folder is not inside it.
    pub sandbox_mismatch: bool,
}

/// Where an update runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// In the launcher, unelevated.
    InProcess,
    /// In the elevated helper (UAC prompt), as before.
    Elevated,
}

/// What this run needs besides the game files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    /// The Easy Anti-Cheat service is installed with the update.
    pub install_eac: bool,
    /// The Visual C++ runtime was staged with the update.
    pub runtime: bool,
    /// The old Inno Setup install's per-machine pieces are on this machine (the elevated helper
    /// retires them after an update).
    pub old_machine_install: bool,
}

/// The decision: in-process only when both folders are writable, no job is needed and the
/// sandbox matches. Pure, so every rule is a test.
pub fn route(facts: &Facts) -> Route {
    if facts.game == Access::Writable
        && facts.documents == Access::Writable
        && facts.jobs.is_empty()
        && !facts.sandbox_mismatch
    {
        Route::InProcess
    } else {
        Route::Elevated
    }
}

/// The administrator jobs `needs` implies, in the helper's fixed order.
pub fn jobs(needs: Needs) -> Vec<Job> {
    let mut jobs = Vec::new();
    if needs.runtime {
        jobs.push(Job::InstallRuntime);
    }
    if needs.install_eac {
        jobs.push(Job::InstallEac);
    }
    if needs.old_machine_install {
        jobs.push(Job::RetireOldLauncherMachine);
    }
    jobs
}

/// With a `--data-dir` sandbox, the Documents data folder and the staging folder must be inside
/// it (the launcher must not change the real machine's data from a sandbox).
pub fn sandbox_mismatch(data_dir: Option<&Path>, documents: &Path, staging: &Path) -> bool {
    data_dir.is_some_and(|root| {
        !fsutil::is_strictly_within(root, documents) || !fsutil::is_strictly_within(root, staging)
    })
}

/// Probes `folder` for real: it must be a plain directory (no link on it or above it) in which
/// this user can create and remove a file.
pub fn probe_folder(folder: &Path) -> Access {
    let Ok(folder) = std::path::absolute(folder) else {
        return Access::Unknown;
    };
    let plain_dir = fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir())
        && !fsutil::has_reparse_ancestor(&folder).unwrap_or(true);
    if !plain_dir {
        return Access::Unknown;
    }
    let probe = folder.join(format!(
        ".generalsonline-write-probe-{}",
        fsutil::unique_token()
    ));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            if fs::remove_file(&probe).is_ok() {
                Access::Writable
            } else {
                // Created but not removable: something is odd here, do not guess.
                Access::Unknown
            }
        }
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Access::NotWritable,
        Err(_) => Access::Unknown,
    }
}

/// Probes both folders and collects the facts for [`route`].
pub fn probe(
    game: &Path,
    documents: &Path,
    staging: &Path,
    data_dir: Option<&Path>,
    needs: Needs,
) -> Facts {
    Facts {
        game: probe_folder(game),
        documents: probe_folder(documents),
        jobs: jobs(needs),
        sandbox_mismatch: sandbox_mismatch(data_dir, documents, staging),
    }
}

/// The outcome of an in-process apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    /// The same report the elevated helper writes for the relaunched launcher.
    pub report: UpdateResult,
    /// The apply was refused access to a file and rolled back completely: the elevated helper
    /// may still do it (a file this user cannot replace in a folder it can write).
    pub needs_elevation: bool,
}

/// A failure the elevated helper may get past: access denied, and nothing was left changed.
pub fn needs_elevation(failure: &ApplyFailure) -> bool {
    failure.restored
        && matches!(&failure.error, UpdateError::Io(error)
            if error.kind() == io::ErrorKind::PermissionDenied)
}

/// Applies the staged update here, unelevated, through the helper's apply. `paths` are the
/// launcher's own (the sandbox's with `--data-dir`). Call it off the UI thread.
pub fn apply(
    request: &ApplyRequest,
    settings: &UpdaterSettings,
    paths: &AppPaths,
    eac: &dyn EacInstaller,
    game_running: &dyn Fn() -> bool,
    play_after: bool,
    set_aside_journal: bool,
) -> Applied {
    log::info(
        AREA,
        "Applying the update in the launcher (no elevation needed)",
    );
    let outcome = helper::apply_request(
        request,
        settings,
        paths,
        eac,
        game_running,
        set_aside_journal,
    );
    let needs_elevation = outcome.as_ref().err().is_some_and(needs_elevation);
    Applied {
        report: helper::update_report(request, &outcome, play_after, None),
        needs_elevation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        testutil::zip_bytes,
        updater::{
            Cancel,
            apply::{self, ApplyEnv, Mode},
            extract,
            journal::{self, FaultPlan, Recovery},
            testkit::{make_dir_link, snapshot},
        },
    };
    use std::path::PathBuf;

    fn all_good() -> Facts {
        Facts {
            game: Access::Writable,
            documents: Access::Writable,
            jobs: Vec::new(),
            sandbox_mismatch: false,
        }
    }

    #[test]
    fn only_writable_folders_without_administrator_jobs_apply_in_process() {
        assert_eq!(route(&all_good()), Route::InProcess);
        for access in [Access::NotWritable, Access::Unknown] {
            assert_eq!(
                route(&Facts {
                    game: access,
                    ..all_good()
                }),
                Route::Elevated
            );
            assert_eq!(
                route(&Facts {
                    documents: access,
                    ..all_good()
                }),
                Route::Elevated
            );
        }
        for job in [
            Job::InstallRuntime,
            Job::GrantGeneralsFolderAccess,
            Job::GrantZeroHourFolderAccess,
            Job::InstallEac,
            Job::RetireOldLauncherMachine,
        ] {
            assert_eq!(
                route(&Facts {
                    jobs: vec![job],
                    ..all_good()
                }),
                Route::Elevated,
                "{job:?}"
            );
        }
        assert_eq!(
            route(&Facts {
                sandbox_mismatch: true,
                ..all_good()
            }),
            Route::Elevated
        );
    }

    #[test]
    fn the_needs_become_the_helpers_jobs_in_order() {
        assert!(jobs(Needs::default()).is_empty());
        assert_eq!(
            jobs(Needs {
                runtime: true,
                ..Needs::default()
            }),
            [Job::InstallRuntime]
        );
        let all = jobs(Needs {
            install_eac: true,
            runtime: true,
            old_machine_install: true,
        });
        assert_eq!(
            all,
            [
                Job::InstallRuntime,
                Job::InstallEac,
                Job::RetireOldLauncherMachine
            ]
        );
        assert!(helper::validate_jobs(&all).is_ok());
    }

    #[test]
    fn a_sandbox_must_hold_the_documents_and_the_staging() {
        let root = Path::new(r"D:\sandbox");
        let docs = root.join(r"Documents\Command and Conquer Generals Zero Hour Data");
        let staging = root.join(r"LocalAppData\GeneralsOnline\Updates\240117-a");
        assert!(!sandbox_mismatch(
            None,
            Path::new(r"C:\Users\A\Documents"),
            &staging
        ));
        assert!(!sandbox_mismatch(Some(root), &docs, &staging));
        assert!(sandbox_mismatch(
            Some(root),
            Path::new(r"C:\Users\A\Documents\Command and Conquer Generals Zero Hour Data"),
            &staging
        ));
        assert!(sandbox_mismatch(
            Some(root),
            &docs,
            Path::new(r"C:\Users\A\AppData\Local\GeneralsOnline\Updates\x")
        ));
    }

    #[test]
    fn the_write_probe_is_real_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        if fsutil::has_reparse_ancestor(dir.path()).unwrap_or(true) {
            eprintln!("skipped: the temporary folder is below a link");
            return;
        }
        assert_eq!(probe_folder(dir.path()), Access::Writable);
        assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
        assert_eq!(probe_folder(&dir.path().join("missing")), Access::Unknown);
        let file = dir.path().join("file.txt");
        fs::write(&file, b"x").unwrap();
        assert_eq!(probe_folder(&file), Access::Unknown);
        let target = dir.path().join("target");
        fs::create_dir_all(&target).unwrap();
        let link = dir.path().join("link");
        if make_dir_link(&link, &target) {
            // A link (or a folder below one) is never "writable": the helper decides.
            assert_eq!(probe_folder(&link), Access::Unknown);
            fs::create_dir_all(target.join("inner")).unwrap();
            assert_eq!(probe_folder(&link.join("inner")), Access::Unknown);
        } else {
            eprintln!("skipped the link part: cannot create a directory junction here");
        }
        let facts = probe(
            dir.path(),
            &dir.path().join("missing"),
            dir.path(),
            None,
            Needs::default(),
        );
        assert_eq!(facts.game, Access::Writable);
        assert_eq!(route(&facts), Route::Elevated);
    }

    const OLD_EXE: &[u8] = b"MZ old\x00111111\x00\x00Version:ProductTitle\x00";
    const NEW_EXE: &[u8] = b"MZ new\x00240117\x00\x00Version:ProductTitle\x00";

    struct Fixture {
        dir: tempfile::TempDir,
        game: PathBuf,
        paths: AppPaths,
        staging: PathBuf,
    }

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// A sandbox (`--data-dir`) with an installed older release and a staged newer one.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(&dir.path().join("data"));
        let game = dir.path().join("Zero Hour");
        write(&game.join("Generals.exe"), b"generals");
        write(&game.join("GeneralsOnlineZH_60.exe"), OLD_EXE);
        write(&game.join(".generalsonline-version"), b"111111");
        write(&game.join("user.txt"), b"mine");
        fs::create_dir_all(paths.documents_data()).unwrap();
        let staging = super::super::prepare::updates_root(paths.local_root()).join("240117-t");
        fs::create_dir_all(staging.join("helper")).unwrap();
        fs::write(staging.join("helper").join(helper::HELPER_EXE), b"helper").unwrap();
        let archive = staging.join("package.zip");
        fs::write(
            &archive,
            zip_bytes(&[
                ("GeneralsOnlineZH_60.exe", NEW_EXE),
                ("Data/INI/new.ini", b"ini"),
                ("Maps/NewMap/new.map", b"new map"),
            ]),
        )
        .unwrap();
        extract::extract_safely(&archive, &staging.join("payload"), &Cancel::new()).unwrap();
        fs::remove_file(archive).unwrap();
        Fixture {
            dir,
            game,
            paths,
            staging,
        }
    }

    fn request(fx: &Fixture) -> ApplyRequest {
        ApplyRequest {
            staging: fx.staging.clone(),
            target: fx.game.clone(),
            documents: fx.paths.documents_data().to_path_buf(),
            version: "240117".into(),
            install_eac: false,
            install_eos: false,
            mode: Mode::Interactive,
        }
    }

    fn settings() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    #[test]
    fn an_in_process_apply_installs_like_the_helper_and_reports_the_same() {
        let fx = fixture();
        let s = settings();
        let docs = fx.paths.documents_data().to_path_buf();
        // The sandbox holds everything, both folders are writable, nothing needs an
        // administrator: the launcher applies it itself.
        let facts = probe(
            &fx.game,
            &docs,
            &fx.staging,
            fx.paths.override_root(),
            Needs::default(),
        );
        if fsutil::has_reparse_ancestor(fx.dir.path()).unwrap_or(true) {
            eprintln!("skipped the route part: the temporary folder is below a link");
        } else {
            assert_eq!(route(&facts), Route::InProcess, "{facts:?}");
        }
        let applied = apply(
            &request(&fx),
            &s,
            &fx.paths,
            &apply::SystemEacInstaller,
            &|| false,
            true,
            false,
        );
        assert!(applied.report.ok, "{:?}", applied.report);
        assert!(!applied.needs_elevation);
        assert_eq!(applied.report.version, "240117");
        assert!(applied.report.should_auto_launch());
        assert_eq!(
            fs::read(fx.game.join("GeneralsOnlineZH_60.exe")).unwrap(),
            NEW_EXE
        );
        assert_eq!(
            fs::read_to_string(fx.game.join(&s.installed_version_file)).unwrap(),
            "240117"
        );
        assert_eq!(fs::read(fx.game.join("user.txt")).unwrap(), b"mine");
        assert!(crate::inventory::inventory_path(&fx.game).is_file());
        // No journal, no lock left; the staging stays for the start-up clean-up.
        assert!(!journal::journal_exists(&fx.game));
        assert!(!journal::UpdateLock::is_held(&fx.game));
        assert!(fx.staging.join("payload").is_dir());
        // A game that runs stops it before anything changes, like the helper.
        let before = snapshot(&fx.game);
        let running = apply(
            &request(&fx),
            &s,
            &fx.paths,
            &apply::SystemEacInstaller,
            &|| true,
            true,
            false,
        );
        assert!(!running.report.ok && running.report.restored && !running.report.play_after);
        assert!(!running.needs_elevation);
        assert_eq!(snapshot(&fx.game), before);
    }

    #[test]
    fn a_killed_in_process_apply_is_recovered_at_the_next_start_like_a_helpers() {
        let fx = fixture();
        let s = settings();
        let before = snapshot(&fx.game);
        let env = ApplyEnv {
            settings: &s,
            eac: &apply::SystemEacInstaller,
            game_running: &|| false,
            control_bar_files: Vec::new(),
            restart_marker: None,
            faults: Some(FaultPlan::crash_at(6)),
        };
        assert!(apply::apply_staged_with(&request(&fx), &env, false).is_err());
        assert!(journal::journal_exists(&fx.game));
        assert_eq!(
            helper::recover_in_process(&fx.game, fx.paths.documents_data()).unwrap(),
            Recovery::RolledBack
        );
        assert_eq!(snapshot(&fx.game), before);
    }

    #[test]
    fn only_a_repair_sets_an_unusable_journal_aside() {
        let fx = fixture();
        let s = settings();
        fs::write(journal::journal_path(&fx.game), "garbage\n{}\n").unwrap();
        // A plain update stops at the journal and changes nothing.
        let update = apply(
            &request(&fx),
            &s,
            &fx.paths,
            &apply::SystemEacInstaller,
            &|| false,
            false,
            false,
        );
        assert!(!update.report.ok);
        assert!(
            update
                .report
                .message
                .as_deref()
                .is_some_and(|m| m.contains("journal cannot be used")),
            "{:?}",
            update.report
        );
        assert_eq!(
            fs::read_to_string(journal::journal_path(&fx.game)).unwrap(),
            "garbage\n{}\n"
        );
        // The repair renames it (never deletes it) and installs the release.
        let repair = apply(
            &request(&fx),
            &s,
            &fx.paths,
            &apply::SystemEacInstaller,
            &|| false,
            false,
            true,
        );
        assert!(repair.report.ok, "{:?}", repair.report);
        assert!(!journal::journal_exists(&fx.game));
        let kept: Vec<_> = fs::read_dir(&fx.game)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".unusable-"))
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(
            fs::read_to_string(fx.game.join(&kept[0])).unwrap(),
            "garbage\n{}\n"
        );
        assert_eq!(
            fs::read(fx.game.join("GeneralsOnlineZH_60.exe")).unwrap(),
            NEW_EXE
        );
    }

    #[test]
    fn only_a_complete_rollback_after_access_denied_retries_elevated() {
        let denied = || UpdateError::Io(io::Error::from(io::ErrorKind::PermissionDenied));
        let failure = |error, restored| ApplyFailure {
            error,
            changed: true,
            restored,
        };
        assert!(needs_elevation(&failure(denied(), true)));
        assert!(!needs_elevation(&failure(denied(), false)));
        assert!(!needs_elevation(&failure(UpdateError::GameRunning, true)));
        assert!(!needs_elevation(&failure(UpdateError::Busy, true)));
    }
}
