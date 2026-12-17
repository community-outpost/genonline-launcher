use super::{
    EAC_DIR, EAC_SETUP, EXIT_FAILED, EXIT_OK, EXIT_RESTART_REQUIRED, Job,
    fixtures::{JobSystem, job_staging, run_jobs},
    jobs::{JOBS_FILE, read_jobs_report},
    validate_jobs,
};
use crate::{
    game::paths::AppPaths,
    platform::registry::{Hive, View},
    settings::config::UpdaterSettings,
};
use std::path::{Path, PathBuf};

#[test]
fn every_job_runs_once_in_order_in_one_helper_run() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(
        dir.path(),
        &[
            Job::InstallRuntime,
            Job::InstallEac,
            Job::RetireOldLauncherMachine,
        ],
    );
    let system = JobSystem::new(&staging);
    // Outside a sandbox the old per-machine install is retired too.
    let code = run_jobs(&staging, None, &system);
    assert_eq!(code, EXIT_OK);
    let product = UpdaterSettings::load_validated()
        .unwrap()
        .easy_anticheat
        .product_id;
    assert_eq!(
        system.calls.list(),
        [
            "runtime /install /quiet /norestart".to_owned(),
            format!(
                "eac {} {product}",
                staging.join(EAC_DIR).join(EAC_SETUP).display()
            ),
            "retire".to_owned(),
        ]
    );
    let report = read_jobs_report(&staging).unwrap();
    assert_eq!(
        report
            .jobs
            .iter()
            .map(|r| (r.job, r.ok))
            .collect::<Vec<_>>(),
        [
            (Job::InstallRuntime, true),
            (Job::InstallEac, true),
            (Job::RetireOldLauncherMachine, true)
        ]
    );
    assert_eq!(report.error, None);
}

const ZH_RECORD: &str = r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour";
const GENERALS_RECORD: &str = r"SOFTWARE\Electronic Arts\EA Games\Generals";
const DECADE_RECORD: &str =
    r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer The First Decade";

fn game_folder(dir: &Path, archive: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(archive), "inert test fixture").unwrap();
    if archive == "INI.big" {
        for name in crate::game::detect::GENERALS_DATA_FILES {
            std::fs::write(dir.join(name), "inert test fixture").unwrap();
        }
    }
    dir.to_path_buf()
}

/// `grant_zero_hour_folder_access` grants only the `HKLM`-recorded folders that pass every rule, never an HKCU-only, non-game, Windows or already writable folder, nor the recorded Generals folder (B2).
#[test]
fn grant_game_folder_access_grants_only_hklm_backed_game_folders() {
    use crate::game::folder_access::Outcome;
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::GrantZeroHourFolderAccess]);
    let games = dir.path().join("Games");
    let zero_hour = game_folder(&games.join("Zero Hour"), "W3DZH.big");
    let generals = game_folder(&games.join("Generals"), "INI.big");
    let user_only = game_folder(&games.join("User Zero Hour"), "W3DZH.big");
    let writable = game_folder(&games.join("Writable Zero Hour"), "W3DZH.big");
    let windows = dir.path().join("Windows");
    let under_windows = game_folder(&windows.join("Zero Hour"), "W3DZH.big");
    let not_game = games.join("Empty");
    std::fs::create_dir_all(&not_game).unwrap();
    let mut system = JobSystem::new(&staging);
    let lm = Hive::LocalMachine;
    let records = &mut system.records;
    records.set(lm, View::Registry32, ZH_RECORD, "InstallPath", &zero_hour);
    records.set(
        lm,
        View::Registry64,
        GENERALS_RECORD,
        "InstallPath",
        &generals,
    );
    records.set(
        lm,
        View::Registry64,
        r"SOFTWARE\Electronic Arts\EA Games\ZeroHour",
        "InstallPath",
        &writable,
    );
    records.set(
        lm,
        View::Registry32,
        DECADE_RECORD,
        "zh_folder",
        &under_windows,
    );
    records.set(lm, View::Registry64, DECADE_RECORD, "zh_folder", &not_game);
    for view in [View::Default, View::Registry32, View::Registry64] {
        records.set(
            Hive::CurrentUser,
            view,
            ZH_RECORD,
            "InstallPath",
            &user_only,
        );
    }
    system.access.writable.push(writable.clone());
    system.access.windows = Some(windows);
    let system = system.wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
    assert_eq!(
        system.calls.list(),
        [format!("grant {}", zero_hour.display())]
    );
    let report = read_jobs_report(&staging).unwrap();
    assert_eq!(report.jobs.len(), 1);
    let result = &report.jobs[0];
    assert_eq!(
        (result.job, result.ok, &result.message),
        (Job::GrantZeroHourFolderAccess, true, &None)
    );
    assert_eq!(
        result
            .folders
            .iter()
            .map(|f| (f.path.clone(), f.outcome.clone()))
            .collect::<Vec<_>>(),
        [
            (zero_hour, Outcome::Granted),
            (under_windows, Outcome::UnderWindows),
            (writable, Outcome::AlreadyWritable),
        ]
    );
    assert!(!result.folders.iter().any(|f| f.path == generals));
}

/// B2: each game's job opens only that game's recorded folders, in the fixed order with Generals first.
#[test]
fn each_folder_access_job_opens_only_its_own_game() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(
        dir.path(),
        &[
            Job::GrantGeneralsFolderAccess,
            Job::GrantZeroHourFolderAccess,
        ],
    );
    let zero_hour = game_folder(&dir.path().join("Zero Hour"), "W3DZH.big");
    let generals = game_folder(&dir.path().join("Generals"), "INI.big");
    let mut system = JobSystem::new(&staging);
    let lm = Hive::LocalMachine;
    system
        .records
        .set(lm, View::Registry32, ZH_RECORD, "InstallPath", &zero_hour);
    system.records.set(
        lm,
        View::Registry32,
        GENERALS_RECORD,
        "InstallPath",
        &generals,
    );
    system.access.windows = Some(dir.path().join("Windows"));
    let system = system.wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
    assert_eq!(
        system.calls.list(),
        [
            format!("grant {}", generals.display()),
            format!("grant {}", zero_hour.display()),
        ]
    );
    let report = read_jobs_report(&staging).unwrap();
    let folders = |i: usize| {
        report.jobs[i]
            .folders
            .iter()
            .map(|f| f.path.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(report.jobs[0].job, Job::GrantGeneralsFolderAccess);
    assert_eq!(folders(0), [generals]);
    assert_eq!(folders(1), [zero_hour]);
}

/// The folder access job cleans the compatibility settings of its own game only, and an unreadable store never fails the job.
#[test]
fn the_folder_access_job_cleans_the_compatibility_settings_of_its_game() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::GrantZeroHourFolderAccess]);
    let zero_hour = game_folder(&dir.path().join("Zero Hour"), "W3DZH.big");
    let eac = zero_hour.join("eac_launch_genonline.exe");
    let generals_exe = zero_hour
        .join("genonline")
        .join("live")
        .join("genonline_generals.exe");
    let mut system = JobSystem::new(&staging);
    system.records.set(
        Hive::LocalMachine,
        View::Registry32,
        ZH_RECORD,
        "InstallPath",
        &zero_hour,
    );
    system.access.windows = Some(dir.path().join("Windows"));
    let entry = |path: &Path| {
        (
            path.to_string_lossy().into_owned(),
            "~ RUNASADMIN".to_owned(),
        )
    };
    *system.compat.entries.lock().unwrap() = vec![entry(&eac), entry(&generals_exe)];
    let system = system.wired();

    assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
    assert_eq!(
        *system.compat.entries.lock().unwrap(),
        [entry(&generals_exe)]
    );

    let mut failing = JobSystem::new(&staging);
    failing.records.set(
        Hive::LocalMachine,
        View::Registry32,
        ZH_RECORD,
        "InstallPath",
        &zero_hour,
    );
    failing.access.windows = Some(dir.path().join("Windows"));
    failing.compat.fail = true;
    let failing = failing.wired();
    assert_eq!(run_jobs(&staging, None, &failing), EXIT_OK);
}

/// The all-users repair cleans the launcher's exes wherever they are, and an unreadable store fails the job with its reason.
#[test]
fn the_all_users_compat_job_cleans_the_launcher_exes() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::CleanAllUsersCompat]);
    let entry = |path: &str, data: &str| (path.to_owned(), data.to_owned());
    let system = JobSystem::new(&staging);
    *system.compat.entries.lock().unwrap() = vec![
        entry(
            r"C:\Users\x\AppData\Local\genonline\live\genonline_zerohour.exe",
            "~ RUNASADMIN",
        ),
        entry(r"C:\Games\Zero Hour\generals.exe", "~ RUNASADMIN"),
    ];
    let system = system.wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
    assert_eq!(
        *system.compat.entries.lock().unwrap(),
        [entry(r"C:\Games\Zero Hour\generals.exe", "~ RUNASADMIN")]
    );

    let mut failing = JobSystem::new(&staging);
    failing.compat.fail = true;
    let failing = failing.wired();
    assert_eq!(run_jobs(&staging, None, &failing), EXIT_FAILED);
    let report = read_jobs_report(&staging).unwrap();
    assert!(!report.succeeded());
    assert!(
        report.jobs[0]
            .message
            .as_deref()
            .unwrap()
            .contains("denied")
    );
}

/// A junction named by an `HKLM` record is never granted.
#[test]
fn grant_game_folder_access_skips_a_junction() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::GrantZeroHourFolderAccess]);
    let real = game_folder(&dir.path().join("real"), "W3DZH.big");
    let link = dir.path().join("link");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&real)
        .output()
        .is_ok_and(|o| o.status.success());
    if !made {
        eprintln!("skipped: cannot create a directory junction here");
        return;
    }
    let mut system = JobSystem::new(&staging);
    let lm = Hive::LocalMachine;
    system
        .records
        .set(lm, View::Registry32, ZH_RECORD, "InstallPath", &link);
    system.access.windows = Some(dir.path().join("Windows"));
    let system = system.wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
    assert!(system.calls.list().is_empty());
    let report = read_jobs_report(&staging).unwrap();
    assert_eq!(
        report.jobs[0].folders[0].outcome,
        crate::game::folder_access::Outcome::ReparsePoint
    );
    std::fs::remove_dir(&link).unwrap();
}

/// A sandbox never changes folder access.
#[test]
fn a_sandbox_never_changes_game_folder_access() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::GrantZeroHourFolderAccess]);
    let zero_hour = game_folder(&dir.path().join("Zero Hour"), "W3DZH.big");
    let mut system = JobSystem::new(&staging);
    let lm = Hive::LocalMachine;
    system
        .records
        .set(lm, View::Registry32, ZH_RECORD, "InstallPath", &zero_hour);
    system.access.windows = Some(dir.path().join("Windows"));
    let system = system.wired();
    let data = dir.path().join("data");
    assert_eq!(run_jobs(&staging, Some(&data), &system), EXIT_OK);
    assert!(system.calls.list().is_empty());
    let report = read_jobs_report(&staging).unwrap();
    assert!(report.jobs[0].ok && report.jobs[0].folders.is_empty());
}

/// Nothing elevated runs from a folder the job opened, so the staged setup runs and not the planted one.
#[test]
fn nothing_runs_from_a_granted_game_folder() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(
        dir.path(),
        &[
            Job::InstallRuntime,
            Job::GrantZeroHourFolderAccess,
            Job::InstallEac,
        ],
    );
    let zero_hour = game_folder(&dir.path().join("Zero Hour"), "W3DZH.big");
    let planted = zero_hour.join("EasyAntiCheat").join(EAC_SETUP);
    std::fs::create_dir_all(planted.parent().unwrap()).unwrap();
    std::fs::write(&planted, "planted").unwrap();
    let mut system = JobSystem::new(&staging);
    let lm = Hive::LocalMachine;
    system
        .records
        .set(lm, View::Registry32, ZH_RECORD, "InstallPath", &zero_hour);
    system.access.windows = Some(dir.path().join("Windows"));
    let system = system.wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
    let calls = system.calls.list();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert_eq!(calls[1], format!("grant {}", zero_hour.display()));
    let staged = staging.join(EAC_DIR).join(EAC_SETUP);
    assert!(calls[2].starts_with(&format!("eac {}", staged.display())));
    let game = zero_hour.display().to_string();
    assert!(calls.iter().skip(2).all(|call| !call.contains(&game)));
}

/// E1: `<staging>\eac` as a junction: the job fails and the setup never runs.
#[test]
fn a_junction_for_the_staged_eac_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallEac]);
    let real = dir.path().join("elsewhere");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join(EAC_SETUP), "other bytes").unwrap();
    std::fs::remove_dir_all(staging.join(EAC_DIR)).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(staging.join(EAC_DIR))
        .arg(&real)
        .output()
        .is_ok_and(|o| o.status.success());
    if !made {
        eprintln!("skipped: cannot create a directory junction here");
        return;
    }
    let system = JobSystem::new(&staging);
    assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
    assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
    let report = read_jobs_report(&staging).unwrap();
    assert!(!report.jobs[0].ok);
    std::fs::remove_dir(staging.join(EAC_DIR)).unwrap();
}

/// The job removes `GeneralsOnlineZH.exe` from the Zero Hour folders
/// the `HKLM` records name, never from a folder only `HKCU` names.
#[test]
fn retiring_the_machine_install_removes_the_old_launcher_from_hklm_game_folders() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::RetireOldLauncherMachine]);
    let games = dir.path().join("Games");
    let zero_hour = game_folder(&games.join("Zero Hour"), "W3DZH.big");
    let user_only = game_folder(&games.join("User Zero Hour"), "W3DZH.big");
    for folder in [&zero_hour, &user_only] {
        std::fs::write(
            folder.join(crate::game::legacy::GAME_FOLDER_LAUNCHER),
            "old",
        )
        .unwrap();
    }
    let mut system = JobSystem::new(&staging);
    let records = &mut system.records;
    records.set(
        Hive::LocalMachine,
        View::Registry32,
        ZH_RECORD,
        "InstallPath",
        &zero_hour,
    );
    records.set(
        Hive::CurrentUser,
        View::Default,
        ZH_RECORD,
        "InstallPath",
        &user_only,
    );
    let system = system.wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
    assert_eq!(system.calls.list(), ["retire"]);
    assert!(
        !zero_hour
            .join(crate::game::legacy::GAME_FOLDER_LAUNCHER)
            .exists()
    );
    assert!(zero_hour.join("W3DZH.big").exists());
    assert!(
        user_only
            .join(crate::game::legacy::GAME_FOLDER_LAUNCHER)
            .exists()
    );
}

#[test]
fn a_sandbox_never_retires_the_machine_install() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let staging = job_staging(dir.path(), &[Job::RetireOldLauncherMachine]);
    let system = JobSystem::new(&staging);
    assert_eq!(run_jobs(&staging, Some(&data), &system), EXIT_OK);
    assert!(system.calls.list().is_empty());
    assert!(read_jobs_report(&staging).unwrap().jobs[0].ok);
}

#[test]
fn the_installed_easy_anticheat_service_is_preferred_and_nothing_runs_from_a_game_folder() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallEac]);
    let service = dir.path().join("EasyAntiCheat_EOS.exe");
    std::fs::write(&service, "service").unwrap();
    let system = JobSystem {
        service_setup: Some(service.clone()),
        ..JobSystem::new(&staging)
    }
    .wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
    assert_eq!(system.calls.list().len(), 1);
    assert!(system.calls.list()[0].contains(&service.display().to_string()));
    // Without a service and without a staged setup the job fails and no other file is tried.
    let bare = dir.path().join("bare");
    let staging = job_staging(&bare, &[Job::InstallEac]);
    std::fs::remove_file(staging.join(EAC_DIR).join(EAC_SETUP)).unwrap();
    let system = JobSystem::new(&staging);
    assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
    assert!(system.calls.list().is_empty());
    let report = read_jobs_report(&staging).unwrap();
    assert!(!report.jobs[0].ok && report.jobs[0].message.is_some());
}

#[test]
fn one_failed_job_does_not_stop_or_undo_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime, Job::InstallEac]);
    let system = JobSystem {
        runtime_code: 1603,
        ..JobSystem::new(&staging)
    }
    .wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
    assert_eq!(system.calls.list().len(), 2);
    let report = read_jobs_report(&staging).unwrap();
    assert!(!report.jobs[0].ok && report.jobs[0].message.as_ref().unwrap().contains("1603"));
    assert!(report.jobs[1].ok);
}

#[test]
fn restart_codes_are_reported_and_marked() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let staging = job_staging(dir.path(), &[Job::InstallEac]);
    let system = JobSystem {
        eac_code: 3010,
        ..JobSystem::new(&staging)
    }
    .wired();
    assert_eq!(
        run_jobs(&staging, Some(&data), &system),
        EXIT_RESTART_REQUIRED
    );
    let report = read_jobs_report(&staging).unwrap();
    assert!(report.jobs[0].ok && report.jobs[0].restart_required);
    let marker =
        crate::anticheat::restart::pending_now(&AppPaths::with_data_dir(&data).pending_restart());
    assert_eq!(marker.unwrap().component, crate::anticheat::eac::COMPONENT);
}

#[test]
fn the_easy_anticheat_job_waits_for_the_game_to_close() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallEac]);
    let system = JobSystem {
        game_running: true,
        ..JobSystem::new(&staging)
    }
    .wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
    assert!(system.calls.list().is_empty());
}

#[test]
fn a_job_list_must_be_known_unique_and_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    let system = JobSystem::new(&staging);
    for bad in [
        r#"{"jobs":[]}"#,
        r#"{"jobs":["install_runtime","install_runtime"]}"#,
        r#"{"jobs":["install_eac","install_runtime"]}"#,
        r#"{"jobs":["apply_update"]}"#,
        r#"{"jobs":["install_runtime"],"path":"C:\\evil.exe"}"#,
        r#"{"jobs":[{"install_runtime":null}]}"#,
        r#"{"jobs":[{"install_runtime":{}}]}"#,
        "not json",
    ] {
        std::fs::write(staging.join(JOBS_FILE), bad).unwrap();
        assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED, "{bad}");
        let report = read_jobs_report(&staging).unwrap();
        assert!(report.jobs.is_empty() && report.error.is_some(), "{bad}");
    }
    assert!(system.calls.list().is_empty());
    assert!(validate_jobs(&[Job::InstallRuntime, Job::RetireOldLauncherMachine]).is_ok());
}

#[test]
fn the_job_list_runs_only_from_its_staging_copy() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    let system = JobSystem {
        exe: Some(dir.path().join("genonline_launcher.exe")),
        ..JobSystem::default()
    }
    .wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
    assert!(system.calls.list().is_empty());
    assert!(read_jobs_report(&staging).unwrap().error.is_some());
}

/// An Easy Anti-Cheat setup that is not signed (or was swapped) never runs elevated.
#[test]
fn an_unverified_easy_anticheat_setup_never_runs() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallEac]);
    let system = JobSystem {
        real_verify: true,
        ..JobSystem::new(&staging)
    }
    .wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
    assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
    let report = read_jobs_report(&staging).unwrap();
    assert_eq!(
        report.jobs[0].message.as_deref(),
        Some("The Easy Anti-Cheat setup failed verification.")
    );
    // The installed service is verified the same way.
    let service = dir.path().join("EasyAntiCheat_EOS.exe");
    std::fs::write(&service, "not signed").unwrap();
    let system = JobSystem {
        real_verify: true,
        service_setup: Some(service),
        ..JobSystem::new(&staging)
    }
    .wired();
    assert_eq!(run_jobs(&staging, None, &system), EXIT_FAILED);
    assert!(system.calls.list().is_empty());
}

#[test]
fn the_easy_anticheat_setup_is_locked_while_it_runs() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallEac]);
    let system = JobSystem::new(&staging);
    assert_eq!(run_jobs(&staging, None, &system), EXIT_OK);
    let calls = system.calls.list();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("eac "));
    // Released afterwards.
    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .open(staging.join(EAC_DIR).join(EAC_SETUP))
            .is_ok()
    );
}

/// The firewall job allows the client exes of the fixed channel folders where a client is
/// installed: here Zero Hour in a client folder the player chose and Generals, with no client yet,
/// in its default folder. A retail folder without a client gets no rule.
#[test]
fn the_firewall_job_allows_the_installed_client_folders_a_custom_one_included() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::AllowFirewall]);
    let profile = dir.path().join("profile");
    let local = AppPaths::with_data_dir(&profile).local_root().to_path_buf();
    let custom = dir.path().join("D").join("My Games");
    std::fs::create_dir_all(custom.join(r"zerohour\versions")).unwrap();
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(
        local.join("client-folder.zerohour.txt"),
        custom.to_string_lossy().as_bytes(),
    )
    .unwrap();
    let paths = AppPaths::with_data_dir(&profile);
    let zero_hour = game_folder(&dir.path().join("Zero Hour"), "W3DZH.big");
    let mut system = JobSystem::new(&staging);
    system.records.set(
        Hive::LocalMachine,
        View::Registry32,
        ZH_RECORD,
        "InstallPath",
        &zero_hour,
    );
    let system = system.wired();
    // Called with the profile's paths but no sandbox, as the helper is outside one.
    let result = super::job_runner::run_job(Job::AllowFirewall, &staging, None, &paths, &system);
    assert!(result.ok, "{:?}", result.message);
    let rules = system.firewall.rules.lock().unwrap().clone();
    let programs = |name: &str| {
        rules
            .iter()
            .find(|rule| rule.name == name)
            .unwrap()
            .programs
            .clone()
    };
    assert_eq!(rules.len(), 4);
    assert_eq!(
        programs("Generals Online Zero Hour (live)"),
        [custom.join(r"zerohour\live\genonline_zerohour.exe")]
    );
    assert_eq!(
        programs("Generals Online Generals (test)"),
        [local.join(r"generals\test\genonline_generals.exe")]
    );
}

/// A `--data-dir` sandbox never changes the firewall, and a rule netsh refuses fails the job.
#[test]
fn the_firewall_job_skips_a_sandbox_and_reports_a_refused_rule() {
    let dir = tempfile::tempdir().unwrap();
    let sandbox = dir.path().join("sandbox");
    let staging = job_staging(&sandbox, &[Job::AllowFirewall]);
    let system = JobSystem::new(&staging).wired();
    assert_eq!(run_jobs(&staging, Some(&sandbox), &system), EXIT_OK);
    assert!(system.firewall.rules.lock().unwrap().is_empty());

    let staging = job_staging(dir.path(), &[Job::AllowFirewall]);
    let mut failing = JobSystem::new(&staging);
    failing.firewall.fail = true;
    let failing = failing.wired();
    assert_eq!(run_jobs(&staging, None, &failing), EXIT_FAILED);
    let report = read_jobs_report(&staging).unwrap();
    assert!(!report.jobs[0].ok);
    assert!(
        report.jobs[0]
            .message
            .as_deref()
            .unwrap()
            .contains("Generals Online Zero Hour (live)")
    );
}
