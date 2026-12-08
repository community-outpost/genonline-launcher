use super::{
    EXIT_FAILED,
    execute::validate_helper_location,
    invalid,
    job_runner::{jobs_exit_code, run_job},
    jobs::JobsReport,
    system::HelperSystem,
};
use crate::{
    game::paths::AppPaths,
    platform::log,
    updater::{AREA, UpdateError},
};
use std::{io, path::Path};

/// Serves setup's pipe (see `jobpipe` for the rules) and runs each job it names, in order, with the checks of `--apply-jobs`.
pub(super) fn execute_serve(
    staging: &Path,
    pipe: &str,
    parent_pid: u32,
    data_dir: Option<&Path>,
    system: &dyn HelperSystem,
) -> i32 {
    match serve_jobs(staging, pipe, parent_pid, data_dir, system) {
        Ok(report) => {
            if let Some(error) = &report.error {
                log::warning(AREA, &format!("The setup session ended early: {error}"));
            }
            jobs_exit_code(&report)
        }
        Err(error) => {
            log::error(AREA, "Setup jobs refused", &error);
            EXIT_FAILED
        }
    }
}

fn serve_jobs(
    staging: &Path,
    pipe: &str,
    parent_pid: u32,
    data_dir: Option<&Path>,
    system: &dyn HelperSystem,
) -> Result<JobsReport, UpdateError> {
    use crate::updater::jobpipe::{self, Order, Reply, Request};
    validate_helper_location(staging, system.current_exe().as_deref(), false)?;
    if !jobpipe::is_pipe_name(pipe) {
        return Err(invalid("The setup pipe name is invalid."));
    }
    let paths = data_dir.map_or_else(AppPaths::system, AppPaths::with_data_dir);
    // Held for the whole session: the launcher's process id cannot be reused meanwhile.
    let parent = jobpipe::Process::open(parent_pid)
        .map_err(|error| invalid(format!("The launcher process cannot be opened: {error}")))?;
    let server = jobpipe::Server::create(pipe, &parent.user_sid()?).map_err(|error| {
        invalid(format!(
            "The setup pipe could not be created (another process may hold its name): {error}"
        ))
    })?;
    let (connect, idle) = system.serve_timeouts();
    server.accept(connect, &parent)?;
    let client = server.client_pid()?;
    if client != parent_pid {
        return Err(invalid(format!(
            "The setup pipe was opened by process {client}, not by the launcher {parent_pid}."
        )));
    }
    if !system.is_launcher_image(&parent.image()?) {
        return Err(invalid(
            "The launcher that connected is not the one this helper was copied from.",
        ));
    }
    log::info(AREA, "Setup connected; waiting for its jobs");
    let mut order = Order::default();
    let mut report = JobsReport::default();
    loop {
        let line = match server.read_line(idle, &parent) {
            Ok(Some(line)) => line,
            Ok(None) => {
                report.error = Some("The launcher disconnected.".to_owned());
                break;
            }
            Err(error) => {
                report.error = Some(error.to_string());
                if error.kind() == io::ErrorKind::InvalidData {
                    let _ = server.write_line(&Reply::error(error.to_string()).to_line());
                }
                break;
            }
        };
        let request = jobpipe::parse_request(&line).and_then(|request| match request {
            Request::Job(job) => order.admit(job).map(|()| request),
            Request::Done => Ok(request),
        });
        let job = match request {
            Ok(Request::Done) => break,
            Ok(Request::Job(job)) => job,
            Err(message) => {
                log::warning(AREA, &format!("Setup message refused: {message}"));
                let _ = server.write_line(&Reply::error(message.clone()).to_line());
                report.error = Some(message);
                break;
            }
        };
        // A job whose launcher is gone never runs.
        if !server.is_connected() {
            report.error = Some("The launcher disconnected before the job ran.".to_owned());
            break;
        }
        log::info(AREA, &format!("Setup job {job:?}"));
        let result = run_job(job, staging, data_dir, &paths, system);
        if let Some(message) = &result.message {
            log::warning(AREA, &format!("Setup job {job:?} failed: {message}"));
        }
        report.jobs.push(result.clone());
        if let Err(error) = server.write_line(&Reply::result(result).to_line()) {
            report.error = Some(format!("The result could not be sent: {error}"));
            break;
        }
    }
    Ok(report)
}
