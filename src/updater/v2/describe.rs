//! `-describe` (PATCH_FORMAT 6.8) and the v2 gate (13.2).
//!
//! [`describe`] runs `client\<channel>\<game>\genonline_<game>.exe -describe` with stdout piped and
//! classifies what it printed ([`DescribeOutcome`]); [`use_v2`] decides from that, the
//! configuration and this launcher's version whether the v2 client is the one to start
//! ([`Gate`]). The process runner is a trait ([`DescribeRunner`]) so tests need no real exe.
//!
//! Phase B3, T2: a library; the home wiring (T6) calls it.

use super::{ClientFolders, TrustedKeys, V2Game, check_min_launcher, enabled_with};
use crate::{config::UpdaterSettings, paths::AppPaths, selfupdate::Version};
use serde::Deserialize;
use std::{
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// `-describe` prints far less than this; more is not a describing client.
pub const MAX_DESCRIBE_BYTES: usize = 64 * 1024;
/// `-describe` only prints and exits; a client still running after this is killed.
pub const DESCRIBE_TIMEOUT: Duration = Duration::from_secs(10);

/// What a client says about itself (6.8). Unknown keys are ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Description {
    pub schema_version: u64,
    pub requires_launcher: String,
    pub anticheat_interface: u64,
    pub providers: Vec<String>,
}

/// The result of running `-describe`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DescribeOutcome {
    /// Exit 0, valid JSON, `schema_version` 1 and every required field.
    Described(Description),
    /// No client exe in the client folder.
    NoClient,
    /// Any other exit or output: a client older than the contract.
    Old,
    /// The exe could not be started, or did not finish in time (it was killed).
    Failed(String),
}

/// What a runner saw of the process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Run {
    /// The process exited; `code` is `None` without an exit code. `stdout` holds at most the cap
    /// plus one byte; `overflowed` says it printed more than the cap.
    Exited {
        code: Option<i32>,
        stdout: Vec<u8>,
        overflowed: bool,
    },
    /// It was still running at the timeout and was killed.
    TimedOut,
}

/// Runs `<exe> -describe`. An `Err` means it could not be started.
pub trait DescribeRunner {
    fn run(&self, exe: &Path, timeout: Duration, cap: usize) -> io::Result<Run>;
}

/// The real runner: stdout piped, stdin and stderr null, no console window, the client folder
/// as working directory.
pub struct SystemRunner;

impl DescribeRunner for SystemRunner {
    fn run(&self, exe: &Path, timeout: Duration, cap: usize) -> io::Result<Run> {
        let mut command = Command::new(exe);
        command.arg("-describe");
        if let Some(folder) = exe.parent() {
            command.current_dir(folder);
        }
        run_captured(command, timeout, cap, |_| {})
    }
}

/// Runs `-describe` on the installed client of `channel` and `game`.
pub fn describe(paths: &AppPaths, channel: &str, game: V2Game) -> DescribeOutcome {
    describe_with(&SystemRunner, paths, channel, game)
}

/// [`describe`] with an explicit runner.
pub fn describe_with(
    runner: &dyn DescribeRunner,
    paths: &AppPaths,
    channel: &str,
    game: V2Game,
) -> DescribeOutcome {
    let folders = match ClientFolders::new(paths, channel, game) {
        Ok(folders) => folders,
        Err(error) => return DescribeOutcome::Failed(error.to_string()),
    };
    let exe = folders.current().join(game.client_exe());
    if !exe.is_file() {
        return DescribeOutcome::NoClient;
    }
    match runner.run(&exe, DESCRIBE_TIMEOUT, MAX_DESCRIBE_BYTES) {
        // Removed between the check and the start.
        Err(error) if error.kind() == io::ErrorKind::NotFound => DescribeOutcome::NoClient,
        Err(error) => DescribeOutcome::Failed(format!("{} -describe: {error}", exe.display())),
        Ok(Run::TimedOut) => DescribeOutcome::Failed(format!(
            "{} -describe did not finish within {} s",
            exe.display(),
            DESCRIBE_TIMEOUT.as_secs()
        )),
        Ok(Run::Exited {
            code: Some(0),
            stdout,
            overflowed: false,
        }) if stdout.len() <= MAX_DESCRIBE_BYTES => {
            parse(&stdout).map_or(DescribeOutcome::Old, DescribeOutcome::Described)
        }
        Ok(Run::Exited { .. }) => DescribeOutcome::Old,
    }
}

/// Spawns `command` with stdout piped, stdin and stderr null and no console window (as
/// `eac.rs` and `process.rs` start helpers), tells `spawned` its process id, and reads stdout
/// until the process exits, keeping at most `cap` + 1 bytes. A process still running at
/// `timeout`, or whose stdout is still open then, is killed.
fn run_captured(
    mut command: Command,
    timeout: Duration,
    cap: usize,
    spawned: impl FnOnce(u32),
) -> io::Result<Run> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let deadline = Instant::now() + timeout;
    let mut child = command.spawn()?;
    spawned(child.id());
    let mut pipe = child.stdout.take().expect("stdout is piped");
    // The reader drains the pipe (the process never blocks on a full pipe), keeps the first
    // `cap` + 1 bytes and reports at the pipe's end.
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut chunk = [0u8; 8192];
        while let Ok(read) = pipe.read(&mut chunk)
            && read > 0
        {
            let room = (cap + 1).saturating_sub(kept.len());
            kept.extend_from_slice(&chunk[..read.min(room)]);
        }
        let overflowed = kept.len() > cap;
        let _ = sender.send((kept, overflowed));
    });
    let kill = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
        Ok(Run::TimedOut)
    };
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            return kill(&mut child);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok((stdout, overflowed)) => Ok(Run::Exited {
            code: status.code(),
            stdout,
            overflowed,
        }),
        // Something it started still holds stdout open.
        Err(_) => kill(&mut child),
    }
}

#[derive(Deserialize)]
struct RawDescription {
    schema_version: u64,
    requires_launcher: String,
    plugins: RawPlugins,
}

#[derive(Deserialize)]
struct RawPlugins {
    anticheat_interface: u64,
    providers: Vec<String>,
}

/// The description in `stdout`: JSON with `schema_version` 1 and every required field; other
/// keys are ignored, and surrounding whitespace (the line break `echo` adds) is allowed.
fn parse(stdout: &[u8]) -> Option<Description> {
    let raw: RawDescription = serde_json::from_slice(stdout).ok()?;
    (raw.schema_version == 1).then_some(Description {
        schema_version: raw.schema_version,
        requires_launcher: raw.requires_launcher,
        anticheat_interface: raw.plugins.anticheat_interface,
        providers: raw.plugins.providers,
    })
}

/// Which client to *start* (13.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gate {
    /// The legacy client in the retail folder.
    Legacy,
    /// The v2 client, which described itself this way.
    V2(Description),
    /// The v2 client needs a newer launcher (its `requires_launcher`, as printed).
    LauncherTooOld(String),
}

/// Whether the installed v2 client of `channel` is the one to start (13.2). v2 must be
/// [`enabled`](super::enabled) for the channel (`content_format` `v2` there and both key lists
/// hold a key) and the
/// client must have described itself; then a `requires_launcher` above `launcher`, or one this
/// launcher cannot read, is [`Gate::LauncherTooOld`] (compared as a manifest's `min_launcher`
/// is, 6.7), otherwise [`Gate::V2`]. Not enabled, no client, an old client or a failed
/// `-describe` is [`Gate::Legacy`].
///
/// The gate is only about what to *start*. With [`DescribeOutcome::NoClient`] and v2 enabled the
/// home still offers the first v2 install; deciding about installing belongs to the home wiring
/// (T6), not to this gate. Uses the compiled-in key lists; see [`use_v2_with`].
pub fn use_v2(
    settings: &UpdaterSettings,
    channel: &str,
    outcome: DescribeOutcome,
    launcher: Version,
) -> Gate {
    use_v2_with(
        settings,
        channel,
        &TrustedKeys::compiled_in().unwrap_or_default(),
        outcome,
        launcher,
    )
}

/// [`use_v2`] with explicit key lists.
pub fn use_v2_with(
    settings: &UpdaterSettings,
    channel: &str,
    keys: &TrustedKeys,
    outcome: DescribeOutcome,
    launcher: Version,
) -> Gate {
    if !enabled_with(settings, channel, keys) {
        return Gate::Legacy;
    }
    let DescribeOutcome::Described(description) = outcome else {
        return Gate::Legacy;
    };
    match check_min_launcher(&description.requires_launcher, launcher, "the client") {
        Ok(_) => Gate::V2(description),
        Err(_) => Gate::LauncherTooOld(description.requires_launcher),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ContentFormat, ContentFormats};
    use crate::updater::v2::tests::Keys;
    use std::{cell::RefCell, path::PathBuf, process::Command};

    const REAL_OUTPUT: &str = r#"{"schema_version":1,"requires_launcher":"2026.11.0","plugins":{"anticheat_interface":1,"providers":["genonline_eos","genonline_anticheat"]}}"#;

    /// Answers every run with `reply` and records the exe it was asked to run.
    struct Fake {
        reply: RefCell<Option<io::Result<Run>>>,
        asked: RefCell<Vec<PathBuf>>,
    }

    impl Fake {
        fn new(reply: io::Result<Run>) -> Self {
            Self {
                reply: RefCell::new(Some(reply)),
                asked: RefCell::new(Vec::new()),
            }
        }

        fn exited(code: i32, stdout: &[u8]) -> Self {
            Self::new(Ok(Run::Exited {
                code: Some(code),
                stdout: stdout.to_vec(),
                overflowed: false,
            }))
        }
    }

    impl DescribeRunner for Fake {
        fn run(&self, exe: &Path, timeout: Duration, cap: usize) -> io::Result<Run> {
            assert_eq!(timeout, DESCRIBE_TIMEOUT);
            assert_eq!(cap, MAX_DESCRIBE_BYTES);
            self.asked.borrow_mut().push(exe.to_path_buf());
            self.reply.borrow_mut().take().expect("one run")
        }
    }

    /// A sandbox with an (empty) client exe for `live` / Zero Hour.
    fn sandbox() -> (tempfile::TempDir, AppPaths, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let folder = ClientFolders::new(&paths, "live", V2Game::ZeroHour)
            .unwrap()
            .current();
        std::fs::create_dir_all(&folder).unwrap();
        let exe = folder.join("genonline_zerohour.exe");
        std::fs::write(&exe, b"").unwrap();
        (dir, paths, exe)
    }

    fn run_fake(fake: &Fake) -> DescribeOutcome {
        let (_dir, paths, exe) = sandbox();
        let outcome = describe_with(fake, &paths, "live", V2Game::ZeroHour);
        assert_eq!(*fake.asked.borrow(), vec![exe]);
        outcome
    }

    fn real_description() -> Description {
        Description {
            schema_version: 1,
            requires_launcher: "2026.11.0".into(),
            anticheat_interface: 1,
            providers: vec!["genonline_eos".into(), "genonline_anticheat".into()],
        }
    }

    #[test]
    fn exe_names_follow_the_game() {
        assert_eq!(V2Game::ZeroHour.client_exe(), "genonline_zerohour.exe");
        assert_eq!(V2Game::Generals.client_exe(), "genonline_generals.exe");
        assert_eq!(
            V2Game::ZeroHour.protected_exe(),
            "genonline_zerohour_protected.exe"
        );
        assert_eq!(
            V2Game::Generals.protected_exe(),
            "genonline_generals_protected.exe"
        );
    }

    #[test]
    fn a_valid_output_is_described_with_all_fields() {
        let outcome = run_fake(&Fake::exited(0, REAL_OUTPUT.as_bytes()));
        assert_eq!(outcome, DescribeOutcome::Described(real_description()));
        // Unknown keys are ignored.
        let extra = br#"{"schema_version":1,"requires_launcher":"1.0.0","data_layer":{},"plugins":{"anticheat_interface":2,"providers":[],"x":1}}"#;
        let outcome = run_fake(&Fake::exited(0, extra));
        assert_eq!(
            outcome,
            DescribeOutcome::Described(Description {
                schema_version: 1,
                requires_launcher: "1.0.0".into(),
                anticheat_interface: 2,
                providers: vec![],
            })
        );
    }

    #[test]
    fn a_non_zero_exit_is_old() {
        assert_eq!(
            run_fake(&Fake::exited(1, REAL_OUTPUT.as_bytes())),
            DescribeOutcome::Old
        );
        let no_code = Fake::new(Ok(Run::Exited {
            code: None,
            stdout: REAL_OUTPUT.as_bytes().to_vec(),
            overflowed: false,
        }));
        assert_eq!(run_fake(&no_code), DescribeOutcome::Old);
    }

    #[test]
    fn invalid_json_is_old() {
        assert_eq!(run_fake(&Fake::exited(0, b"")), DescribeOutcome::Old);
        assert_eq!(
            run_fake(&Fake::exited(0, b"{not json")),
            DescribeOutcome::Old
        );
        assert_eq!(
            run_fake(&Fake::exited(0, b"Generals Online 2025")),
            DescribeOutcome::Old
        );
    }

    #[test]
    fn a_missing_or_mistyped_field_is_old() {
        for body in [
            r#"{"requires_launcher":"2026.11.0","plugins":{"anticheat_interface":1,"providers":[]}}"#,
            r#"{"schema_version":1,"plugins":{"anticheat_interface":1,"providers":[]}}"#,
            r#"{"schema_version":1,"requires_launcher":"2026.11.0"}"#,
            r#"{"schema_version":1,"requires_launcher":"2026.11.0","plugins":{"providers":[]}}"#,
            r#"{"schema_version":1,"requires_launcher":"2026.11.0","plugins":{"anticheat_interface":1}}"#,
            r#"{"schema_version":1,"requires_launcher":2026,"plugins":{"anticheat_interface":1,"providers":[]}}"#,
        ] {
            assert_eq!(
                run_fake(&Fake::exited(0, body.as_bytes())),
                DescribeOutcome::Old,
                "{body}"
            );
        }
    }

    #[test]
    fn schema_version_2_is_old() {
        let body = REAL_OUTPUT.replace(r#""schema_version":1"#, r#""schema_version":2"#);
        assert_eq!(
            run_fake(&Fake::exited(0, body.as_bytes())),
            DescribeOutcome::Old
        );
    }

    #[test]
    fn output_over_the_cap_is_old() {
        let overflowed = Fake::new(Ok(Run::Exited {
            code: Some(0),
            stdout: REAL_OUTPUT.as_bytes().to_vec(),
            overflowed: true,
        }));
        assert_eq!(run_fake(&overflowed), DescribeOutcome::Old);
        let mut padded = REAL_OUTPUT.as_bytes().to_vec();
        padded.resize(MAX_DESCRIBE_BYTES + 1, b' ');
        assert_eq!(run_fake(&Fake::exited(0, &padded)), DescribeOutcome::Old);
    }

    #[test]
    fn a_missing_exe_is_no_client_and_nothing_runs() {
        let (_dir, paths, exe) = sandbox();
        std::fs::remove_file(&exe).unwrap();
        let fake = Fake::exited(0, REAL_OUTPUT.as_bytes());
        assert_eq!(
            describe_with(&fake, &paths, "live", V2Game::ZeroHour),
            DescribeOutcome::NoClient
        );
        assert!(fake.asked.borrow().is_empty());
        // Another game's client does not count.
        assert_eq!(
            describe_with(&fake, &paths, "live", V2Game::Generals),
            DescribeOutcome::NoClient
        );
        // The real runner with no exe: no client either.
        assert_eq!(
            describe(&paths, "live", V2Game::ZeroHour),
            DescribeOutcome::NoClient
        );
    }

    #[test]
    fn a_spawn_error_or_a_timeout_is_failed() {
        let spawn = Fake::new(Err(io::Error::from(io::ErrorKind::PermissionDenied)));
        assert!(matches!(run_fake(&spawn), DescribeOutcome::Failed(_)));
        let timeout = Fake::new(Ok(Run::TimedOut));
        assert!(matches!(run_fake(&timeout), DescribeOutcome::Failed(_)));
    }

    #[test]
    fn an_unsafe_channel_is_failed() {
        let (_dir, paths, _exe) = sandbox();
        let fake = Fake::exited(0, REAL_OUTPUT.as_bytes());
        assert!(matches!(
            describe_with(&fake, &paths, "..", V2Game::ZeroHour),
            DescribeOutcome::Failed(_)
        ));
        assert!(fake.asked.borrow().is_empty());
    }

    // ---- the real runner, on system tools (never a game exe) --------------------------------

    #[cfg(windows)]
    fn system32(tool: &str) -> PathBuf {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root).join("System32").join(tool)
    }

    #[cfg(windows)]
    #[test]
    fn the_real_runner_captures_stdout_and_the_exit_code() {
        let mut command = Command::new(system32("cmd.exe"));
        // cmd does not undo the `\"` quoting of ordinary arguments; pass the line as written.
        std::os::windows::process::CommandExt::raw_arg(
            &mut command,
            format!("/c echo {REAL_OUTPUT}"),
        );
        let run = run_captured(command, DESCRIBE_TIMEOUT, MAX_DESCRIBE_BYTES, |_| {}).unwrap();
        let Run::Exited {
            code,
            stdout,
            overflowed,
        } = run
        else {
            panic!("{run:?}")
        };
        assert_eq!(code, Some(0));
        assert!(!overflowed);
        assert_eq!(
            super::parse(&stdout),
            Some(real_description()),
            "{}",
            String::from_utf8_lossy(&stdout)
        );

        let mut command = Command::new(system32("cmd.exe"));
        command.args(["/c", "exit", "3"]);
        let run = run_captured(command, DESCRIBE_TIMEOUT, MAX_DESCRIBE_BYTES, |_| {}).unwrap();
        assert!(matches!(run, Run::Exited { code: Some(3), .. }), "{run:?}");
    }

    #[cfg(windows)]
    #[test]
    fn the_real_runner_caps_stdout() {
        let mut command = Command::new(system32("cmd.exe"));
        command.args(["/c", "echo", "0123456789"]);
        let run = run_captured(command, DESCRIBE_TIMEOUT, 4, |_| {}).unwrap();
        let Run::Exited {
            stdout, overflowed, ..
        } = run
        else {
            panic!("{run:?}")
        };
        assert!(overflowed);
        assert_eq!(stdout.len(), 5);
    }

    #[cfg(windows)]
    #[test]
    fn the_real_runner_kills_a_process_at_the_timeout() {
        // ping waits about a second per echo; 30 echoes far outlast the timeout.
        let mut command = Command::new(system32("PING.EXE"));
        command.args(["-n", "30", "127.0.0.1"]);
        let mut pid = None;
        let started = std::time::Instant::now();
        let run = run_captured(
            command,
            Duration::from_millis(500),
            MAX_DESCRIBE_BYTES,
            |id| pid = Some(id),
        )
        .unwrap();
        assert_eq!(run, Run::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10));
        let pid = pid.expect("spawned");
        let listing = Command::new(system32("tasklist.exe"))
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .unwrap();
        let listing = String::from_utf8_lossy(&listing.stdout);
        assert!(
            !listing.contains(&format!("\"{pid}\"")),
            "still running: {listing}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_spawn_error_from_the_real_runner_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let command = Command::new(dir.path().join("missing.exe"));
        assert!(run_captured(command, DESCRIBE_TIMEOUT, MAX_DESCRIBE_BYTES, |_| {}).is_err());
    }

    // ---- the gate (13.2) --------------------------------------------------------------------

    fn launcher() -> Version {
        Version::parse("1.0.16").unwrap()
    }

    /// The shipped configuration: `test` is on v2, `live` on legacy.
    fn v2_settings() -> UpdaterSettings {
        UpdaterSettings::load().unwrap()
    }

    fn described(requires: &str) -> DescribeOutcome {
        let mut description = real_description();
        description.requires_launcher = requires.into();
        DescribeOutcome::Described(description)
    }

    #[test]
    fn the_gate_starts_v2_only_for_a_described_client_this_launcher_runs() {
        let keys = Keys::generate().trusted();
        let settings = v2_settings();
        for requires in ["1.0.16", "1.0.15", "1.0.16.0", "0.9.0"] {
            let outcome = described(requires);
            let DescribeOutcome::Described(description) = outcome.clone() else {
                unreachable!()
            };
            assert_eq!(
                use_v2_with(&settings, "test", &keys, outcome, launcher()),
                Gate::V2(description),
                "{requires}"
            );
        }
    }

    #[test]
    fn the_gate_reports_a_newer_or_unreadable_requires_launcher_as_launcher_too_old() {
        let keys = Keys::generate().trusted();
        let settings = v2_settings();
        // The client's real output against this launcher (1.0.16).
        assert_eq!(
            use_v2_with(&settings, "test", &keys, described("2026.11.0"), launcher()),
            Gate::LauncherTooOld("2026.11.0".into())
        );
        for requires in ["1.0.17", "1.1.0", "99999.0.0", "2.0.0-beta", "", "soon"] {
            assert_eq!(
                use_v2_with(&settings, "test", &keys, described(requires), launcher()),
                Gate::LauncherTooOld(requires.into()),
                "{requires:?}"
            );
        }
    }

    #[test]
    fn the_gate_stays_legacy_without_a_describing_client() {
        let keys = Keys::generate().trusted();
        let settings = v2_settings();
        for outcome in [
            DescribeOutcome::NoClient,
            DescribeOutcome::Old,
            DescribeOutcome::Failed("timed out".into()),
        ] {
            assert_eq!(
                use_v2_with(&settings, "test", &keys, outcome.clone(), launcher()),
                Gate::Legacy,
                "{outcome:?}"
            );
        }
    }

    #[test]
    fn the_gate_stays_legacy_while_v2_is_not_enabled() {
        let keys = Keys::generate().trusted();
        let mut settings = v2_settings();
        // v2 config and keys on, legacy config or no keys off, per channel.
        assert!(super::super::enabled_with(&settings, "test", &keys));
        assert!(!super::super::enabled_with(&settings, "live", &keys));
        assert_eq!(
            use_v2_with(
                &settings,
                "test",
                &TrustedKeys::default(),
                described("1.0.0"),
                launcher()
            ),
            Gate::Legacy
        );
        // Live keeps the legacy client even when a v2 client describes itself.
        assert_eq!(
            use_v2_with(&settings, "live", &keys, described("1.0.0"), launcher()),
            Gate::Legacy
        );
        settings.content_format = ContentFormats::per_channel([("test", ContentFormat::Legacy)]);
        assert!(!super::super::enabled_with(&settings, "test", &keys));
        assert_eq!(
            use_v2_with(&settings, "test", &keys, described("1.0.0"), launcher()),
            Gate::Legacy
        );
        // Not enabled wins over a too-new client too.
        assert_eq!(
            use_v2_with(&settings, "test", &keys, described("2026.11.0"), launcher()),
            Gate::Legacy
        );
    }
}
