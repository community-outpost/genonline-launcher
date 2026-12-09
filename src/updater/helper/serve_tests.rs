use super::{
    EAC_DIR, EAC_SETUP, EXIT_FAILED, EXIT_OK, HelperSystem, Job, SystemHelper, execute,
    fixtures::{JobSystem, job_staging},
    jobs::JOBS_RESULT_FILE,
    parse, serve_jobs_arguments,
};
use crate::{
    game::paths::installed_exe_name,
    settings::config::UpdaterSettings,
    updater::runtime::{self as vc},
};
use std::{io, path::Path, sync::Mutex};

use crate::updater::jobpipe;
use std::time::{Duration, Instant};

/// Runs `--serve-jobs` in a thread while `talk` plays setup (with this process as the
/// launcher unless `parent` says otherwise).
fn serving(
    staging: &Path,
    parent: Option<u32>,
    system: &JobSystem,
    talk: impl FnOnce(&str),
) -> i32 {
    let pipe = jobpipe::new_pipe_name().unwrap();
    let data = staging.join("data");
    let args = serve_jobs_arguments(
        staging,
        &pipe,
        parent.unwrap_or_else(std::process::id),
        Some(&data),
    );
    let command = parse(&args).unwrap();
    std::thread::scope(|scope| {
        let helper = scope.spawn(|| execute(command, system));
        talk(&pipe);
        helper.join().unwrap()
    })
}

/// Connects as setup, with this process as the launcher.
fn connect(pipe: &str) -> io::Result<jobpipe::Client> {
    jobpipe::Client::connect(pipe, std::process::id(), Duration::from_secs(20), &|| true)
}

#[test]
fn serve_runs_each_job_it_is_sent_in_order_and_answers() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    let system = JobSystem::new(&staging);
    let code = serving(&staging, None, &system, |pipe| {
        let mut setup = connect(pipe).unwrap();
        // Nothing runs before it is asked for.
        assert!(system.calls.list().is_empty());
        let runtime = setup.run(Job::InstallRuntime).unwrap();
        assert!(runtime.ok, "{runtime:?}");
        assert_eq!(system.calls.list().len(), 1);
        let eac = setup.run(Job::InstallEac).unwrap();
        assert!(eac.ok && !eac.restart_required, "{eac:?}");
        setup.done().unwrap();
    });
    assert_eq!(code, EXIT_OK);
    let product = UpdaterSettings::load_validated()
        .unwrap()
        .easy_anticheat
        .product_id;
    // The fixed staged places, verified as by --apply-jobs, and no result file is written.
    assert_eq!(
        system.calls.list(),
        [
            "runtime /install /quiet /norestart".to_owned(),
            format!(
                "eac {} {product}",
                staging.join(EAC_DIR).join(EAC_SETUP).display()
            ),
        ]
    );
    assert!(!staging.join(JOBS_RESULT_FILE).exists());
}

#[test]
fn serve_refuses_a_client_that_is_not_the_launcher_that_started_it() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    let system = JobSystem::new(&staging);
    // The helper was started by another process (a harmless stand-in for the launcher).
    let mut other = std::process::Command::new("ping")
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let code = serving(&staging, Some(other.id()), &system, |pipe| {
        let mut setup = connect(pipe).unwrap();
        assert!(setup.run(Job::InstallRuntime).is_err());
    });
    let _ = other.kill();
    let _ = other.wait();
    assert_eq!(code, EXIT_FAILED);
    assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
}

#[test]
fn serve_refuses_a_launcher_whose_exe_is_not_the_helpers_original() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    let system = JobSystem {
        foreign_image: true,
        ..JobSystem::new(&staging)
    }
    .wired();
    let code = serving(&staging, None, &system, |pipe| {
        let mut setup = connect(pipe).unwrap();
        assert!(setup.run(Job::InstallRuntime).is_err());
    });
    assert_eq!(code, EXIT_FAILED);
    assert!(system.calls.list().is_empty());
    // The real check compares the bytes of both exes.
    let own = std::env::current_exe().unwrap();
    assert!(SystemHelper::new().is_launcher_image(&own));
    let helper = staging.join("helper").join(installed_exe_name());
    assert!(!SystemHelper::new().is_launcher_image(&helper));
}

#[test]
fn serve_fails_closed_when_its_pipe_name_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    let system = JobSystem::new(&staging);
    let pipe = jobpipe::new_pipe_name().unwrap();
    let me = jobpipe::Process::open(std::process::id()).unwrap();
    let _squatter = jobpipe::Server::create(&pipe, &me.user_sid().unwrap()).unwrap();
    let started = Instant::now();
    let args = serve_jobs_arguments(&staging, &pipe, std::process::id(), None);
    assert_eq!(execute(parse(&args).unwrap(), &system), EXIT_FAILED);
    // At once, not after waiting for a client.
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(system.calls.list().is_empty());
}

#[test]
fn serve_refuses_bad_messages_and_runs_nothing_after_them() {
    let oversize = format!("{{\"job\":\"install_eac\"{}}}\n", " ".repeat(200));
    let cases: [(&[Job], &str); 8] = [
        (&[], "not json\n"),
        (&[], &oversize),
        (&[], "{\"job\":\"apply_update\"}\n"),
        (
            &[],
            "{\"job\":\"install_eac\",\"path\":\"C:\\\\evil.exe\"}\n",
        ),
        (&[], "{\"path\":\"C:\\\\Games\\\\Zero Hour\\\\game.exe\"}\n"),
        (&[Job::InstallRuntime], "{\"job\":\"install_runtime\"}\n"),
        (&[Job::InstallEac], "{\"job\":\"install_runtime\"}\n"),
        (
            &[],
            "{\"job\":\"install_runtime\"}\n{\"job\":\"install_eac\"}\n",
        ),
    ];
    for (before, bad) in cases {
        let dir = tempfile::tempdir().unwrap();
        let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
        let system = JobSystem::new(&staging);
        let code = serving(&staging, None, &system, |pipe| {
            let mut setup = connect(pipe).unwrap();
            for &job in before {
                assert!(setup.run(job).unwrap().ok);
            }
            setup.send(bad.as_bytes()).unwrap();
            let reply = setup.reply().unwrap().unwrap();
            assert!(reply.result.is_none() && reply.error.is_some(), "{bad}");
            // The session is over: nothing more is read or run.
            let _ = setup.send(b"{\"job\":\"retire_old_launcher_machine\"}\n");
            assert_eq!(setup.reply().unwrap(), None, "{bad}");
        });
        assert_eq!(code, EXIT_FAILED, "{bad}");
        assert_eq!(system.calls.list().len(), before.len(), "{bad}");
    }
}

#[test]
fn serve_never_runs_a_job_after_a_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    let (open, gate) = std::sync::mpsc::channel();
    let system = JobSystem {
        gate: Mutex::new(Some(gate)),
        ..JobSystem::new(&staging)
    }
    .wired();
    let code = serving(&staging, None, &system, |pipe| {
        let mut setup = connect(pipe).unwrap();
        // The job arrives, but setup is gone before the helper gets to it.
        setup
            .send(&jobpipe::Request::Job(Job::InstallRuntime).to_line())
            .unwrap();
        drop(setup);
        open.send(()).unwrap();
    });
    assert_eq!(code, EXIT_FAILED);
    assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
}

#[test]
fn serve_ends_after_its_timeouts() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    let short = Duration::from_millis(300);
    // Nobody connects.
    let system = JobSystem {
        timeouts: Some((short, Duration::from_secs(20))),
        ..JobSystem::new(&staging)
    }
    .wired();
    let started = Instant::now();
    assert_eq!(serving(&staging, None, &system, |_| {}), EXIT_FAILED);
    assert!(started.elapsed() < Duration::from_secs(10));
    // Setup connects and then says nothing.
    let system = JobSystem {
        timeouts: Some((Duration::from_secs(20), short)),
        ..JobSystem::new(&staging)
    }
    .wired();
    let code = serving(&staging, None, &system, |pipe| {
        let mut setup = connect(pipe).unwrap();
        assert_eq!(setup.reply().unwrap(), None);
    });
    assert_eq!(code, EXIT_FAILED);
    assert!(system.calls.list().is_empty());
}

#[test]
fn serve_runs_only_from_its_staging_copy() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    let system = JobSystem {
        exe: Some(dir.path().join("genonline_launcher.exe")),
        timeouts: Some((Duration::from_millis(300), Duration::from_millis(300))),
        ..JobSystem::default()
    }
    .wired();
    let code = serving(&staging, None, &system, |pipe| {
        // No pipe is ever created.
        let error = jobpipe::Client::connect(
            pipe,
            std::process::id(),
            Duration::from_millis(500),
            &|| true,
        )
        .err()
        .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    });
    assert_eq!(code, EXIT_FAILED);
    assert!(system.calls.list().is_empty());
}

/// The staged files are verified again exactly as --apply-jobs does: a runtime that does not
/// match its pin and an unsigned Easy Anti-Cheat setup never run.
#[test]
fn serve_verifies_the_staged_files_like_apply_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let staging = job_staging(dir.path(), &[Job::InstallRuntime]);
    std::fs::write(
        vc::staged_path(&staging, "VC_redist.x86.exe"),
        b"swapped after the download",
    )
    .unwrap();
    let system = JobSystem {
        real_verify: true,
        ..JobSystem::new(&staging)
    }
    .wired();
    let code = serving(&staging, None, &system, |pipe| {
        let mut setup = connect(pipe).unwrap();
        let runtime = setup.run(Job::InstallRuntime).unwrap();
        assert!(!runtime.ok && runtime.message.is_some(), "{runtime:?}");
        let eac = setup.run(Job::InstallEac).unwrap();
        assert_eq!(
            eac.message.as_deref(),
            Some("The Easy Anti-Cheat setup failed verification.")
        );
        setup.done().unwrap();
    });
    assert_eq!(code, EXIT_FAILED);
    assert!(system.calls.list().is_empty(), "{:?}", system.calls.list());
}
