//! One download with SteamCMD: its command line, the answers the player types into it, and how it
//! ended.

use super::output::{Failure, OutputReader, Signal};
use crate::updater::Cancel;
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

/// SteamCMD's exit code after it updated itself, asking to be started again.
const UPDATED_ITSELF: i32 = 42;
/// SteamCMD updates itself at most a few times in a row; more means it cannot.
const MOST_STARTS: usize = 4;
/// How often a running SteamCMD is checked for a Cancel.
const CANCEL_CHECK: Duration = Duration::from_millis(200);
const OUTPUT_CHUNK: usize = 4096;

/// What a download runs.
pub struct SteamCmdRun<'a> {
    pub program: &'a Path,
    /// The Zero Hour folder the app is downloaded into.
    pub install_dir: &'a Path,
    pub account: &'a str,
}

#[derive(Debug)]
pub enum RunEnd {
    Installed,
    Failed(Failure),
    Cancelled,
    /// SteamCMD ended without the app installed, with its exit code.
    Exited(Option<i32>),
    /// SteamCMD did not start.
    NotStarted(io::Error),
}

/// The input of the SteamCMD that runs now, where the player's password and Steam Guard code go.
#[derive(Clone, Default)]
pub struct Answers(Arc<Mutex<Option<ChildStdin>>>);

impl Answers {
    /// Types one line into SteamCMD. The text is not kept or written anywhere else.
    pub fn send(&self, text: &str) -> io::Result<()> {
        let mut input = self
            .0
            .lock()
            .map_err(|_| io::Error::other("the input is poisoned"))?;
        let Some(stdin) = input.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "SteamCMD is not running",
            ));
        };
        stdin.write_all(format!("{text}\n").as_bytes())?;
        stdin.flush()
    }

    fn attach(&self, stdin: Option<ChildStdin>) {
        if let Ok(mut input) = self.0.lock() {
            *input = stdin;
        }
    }
}

/// SteamCMD's arguments: the Windows depots into `install_dir`, signed in as `account`. The
/// password is never among them, as any program of the user can read a command line.
pub fn command_args(install_dir: &Path, account: &str, app: &str) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "+@sSteamCmdForcePlatformType",
        "windows",
        "+force_install_dir",
    ]
    .map(OsString::from)
    .to_vec();
    args.push(install_dir.as_os_str().to_owned());
    args.extend(["+login", account, "+app_update", app, "validate", "+quit"].map(OsString::from));
    args
}

/// Runs SteamCMD until the app is installed, it fails, or `cancel` stops it. SteamCMD that
/// updated itself is started again.
pub fn run(
    download: &SteamCmdRun,
    answers: &Answers,
    cancel: &Cancel,
    on_signal: &mut dyn FnMut(&Signal),
) -> RunEnd {
    for _ in 0..MOST_STARTS {
        let end = run_once(download, answers, cancel, on_signal);
        answers.attach(None);
        if !matches!(end, RunEnd::Exited(Some(UPDATED_ITSELF))) {
            return end;
        }
    }
    RunEnd::Exited(Some(UPDATED_ITSELF))
}

fn run_once(
    download: &SteamCmdRun,
    answers: &Answers,
    cancel: &Cancel,
    on_signal: &mut dyn FnMut(&Signal),
) -> RunEnd {
    let mut command = Command::new(download.program);
    command
        .args(command_args(
            download.install_dir,
            download.account,
            super::app(),
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(folder) = download.program.parent() {
        command.current_dir(folder);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return RunEnd::NotStarted(error),
    };
    answers.attach(child.stdin.take());
    let chunks = forward_output(&mut child);
    let watched = watch(&mut child, &chunks, cancel, on_signal);
    let status = child.wait();
    match watched {
        Watched::Cancelled => RunEnd::Cancelled,
        Watched::Failed(failure) => RunEnd::Failed(failure),
        Watched::Installed => RunEnd::Installed,
        Watched::Ended => RunEnd::Exited(status.ok().and_then(|status| status.code())),
    }
}

enum Watched {
    Installed,
    Failed(Failure),
    Cancelled,
    Ended,
}

/// Reads SteamCMD's output until it closes. A failure or a Cancel ends SteamCMD at once, since it
/// may otherwise wait for an answer that never comes.
fn watch(
    child: &mut Child,
    chunks: &mpsc::Receiver<(usize, Vec<u8>)>,
    cancel: &Cancel,
    on_signal: &mut dyn FnMut(&Signal),
) -> Watched {
    let mut readers = [OutputReader::default(), OutputReader::default()];
    let mut installed = false;
    loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            return Watched::Cancelled;
        }
        let (stream, chunk) = match chunks.recv_timeout(CANCEL_CHECK) {
            Ok(received) => received,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        for signal in readers[stream].read(&chunk) {
            on_signal(&signal);
            match signal {
                Signal::Failed(failure) => {
                    let _ = child.kill();
                    return Watched::Failed(failure);
                }
                Signal::Installed => installed = true,
                _ => {}
            }
        }
    }
    if installed {
        Watched::Installed
    } else {
        Watched::Ended
    }
}

/// SteamCMD's standard output and error, each read on its own thread, tagged 0 and 1.
fn forward_output(child: &mut Child) -> mpsc::Receiver<(usize, Vec<u8>)> {
    let (sender, receiver) = mpsc::channel();
    let streams: [Option<Box<dyn Read + Send>>; 2] = [
        child
            .stdout
            .take()
            .map(|out| Box::new(out) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|err| Box::new(err) as Box<dyn Read + Send>),
    ];
    for (index, stream) in streams.into_iter().enumerate() {
        let Some(mut stream) = stream else { continue };
        let sender = sender.clone();
        thread::spawn(move || {
            let mut buffer = [0u8; OUTPUT_CHUNK];
            while let Ok(read) = stream.read(&mut buffer) {
                if read == 0 || sender.send((index, buffer[..read].to_vec())).is_err() {
                    break;
                }
            }
        });
    }
    receiver
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

    /// A stand-in SteamCMD: a shell script that prints `output` and answers the way SteamCMD does.
    fn fake_steamcmd(dir: &Path, script: &str) -> PathBuf {
        let program = dir.join("steamcmd");
        fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    fn collect(program: &Path, install_dir: &Path, answers: &Answers) -> (RunEnd, Vec<Signal>) {
        let mut signals = Vec::new();
        let download = SteamCmdRun {
            program,
            install_dir,
            account: "player",
        };
        let end = run(&download, answers, &Cancel::new(), &mut |signal| {
            signals.push(signal.clone())
        });
        (end, signals)
    }

    #[test]
    fn the_password_is_never_on_the_command_line() {
        let args = command_args(Path::new("/games/zh"), "player", "2732960");

        assert_eq!(
            args,
            [
                "+@sSteamCmdForcePlatformType",
                "windows",
                "+force_install_dir",
                "/games/zh",
                "+login",
                "player",
                "+app_update",
                "2732960",
                "validate",
                "+quit",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn a_finished_download_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let program = fake_steamcmd(
            dir.path(),
            "echo \"Logging in user '$6' to Steam Public...OK\"\n\
             echo \"Success! App '$8' fully installed.\"",
        );

        let (end, signals) = collect(&program, dir.path(), &Answers::default());

        assert!(matches!(end, RunEnd::Installed), "{end:?}");
        assert_eq!(signals, [Signal::SigningIn, Signal::Installed]);
    }

    #[test]
    fn the_password_answer_reaches_steamcmd_through_its_input() {
        let dir = tempfile::tempdir().unwrap();
        let program = fake_steamcmd(
            dir.path(),
            "printf 'password: '\n\
             read answer\n\
             echo\n\
             [ \"$answer\" = secret ] && echo \"Success! App '2732960' fully installed.\"",
        );
        let answers = Answers::default();
        let replier = answers.clone();

        let mut signals = Vec::new();
        let download = SteamCmdRun {
            program: &program,
            install_dir: dir.path(),
            account: "player",
        };
        let end = run(&download, &answers, &Cancel::new(), &mut |signal| {
            if *signal == Signal::PasswordAsked {
                replier.send("secret").unwrap();
            }
            signals.push(signal.clone());
        });

        assert!(matches!(end, RunEnd::Installed), "{end:?}");
        assert_eq!(signals, [Signal::PasswordAsked, Signal::Installed]);
    }

    #[test]
    fn a_failure_ends_steamcmd_waiting_for_more() {
        let dir = tempfile::tempdir().unwrap();
        let program = fake_steamcmd(
            dir.path(),
            "echo \"ERROR! Failed to install app '2732960' (No subscription)\"\nexec sleep 30",
        );

        let (end, _) = collect(&program, dir.path(), &Answers::default());

        assert!(matches!(end, RunEnd::Failed(Failure::NotOwned)), "{end:?}");
    }

    #[test]
    fn a_self_update_starts_steamcmd_again() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("updated");
        let program = fake_steamcmd(
            dir.path(),
            &format!(
                "if [ ! -e '{marker}' ]; then touch '{marker}'; exit 42; fi\n\
                 echo \"Success! App '2732960' fully installed.\"",
                marker = marker.display()
            ),
        );

        let (end, _) = collect(&program, dir.path(), &Answers::default());

        assert!(matches!(end, RunEnd::Installed), "{end:?}");
    }

    #[test]
    fn an_end_without_the_install_keeps_the_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let program = fake_steamcmd(dir.path(), "exit 8");

        let (end, _) = collect(&program, dir.path(), &Answers::default());

        assert!(matches!(end, RunEnd::Exited(Some(8))), "{end:?}");
    }

    #[test]
    fn cancel_stops_a_waiting_steamcmd() {
        let dir = tempfile::tempdir().unwrap();
        let program = fake_steamcmd(dir.path(), "printf 'password: '\nexec sleep 30");
        let cancel = Cancel::new();
        let stopper = cancel.clone();
        let download = SteamCmdRun {
            program: &program,
            install_dir: dir.path(),
            account: "player",
        };

        let end = run(&download, &Answers::default(), &cancel, &mut |signal| {
            if *signal == Signal::PasswordAsked {
                stopper.cancel();
            }
        });

        assert!(matches!(end, RunEnd::Cancelled), "{end:?}");
    }

    #[test]
    fn an_answer_without_a_running_steamcmd_is_refused() {
        let error = Answers::default().send("secret").unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::NotConnected);
    }
}
