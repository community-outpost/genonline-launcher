use super::invalid;
use crate::{
    platform::vcruntime::RuntimeAction,
    updater::{
        UpdateError,
        apply::{ApplyRequest, Mode},
    },
};
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

const APPLY_UPDATE: &str = "--apply-update";
pub const APPLY_INITIAL_SETUP: &str = "--apply-initial-game-setup";
const RECOVER_UPDATE: &str = "--recover-update";
/// Installs only the Visual C++ runtime (no game update pending).
const INSTALL_RUNTIME: &str = "--install-runtime";
/// Every administrator job of setup in one elevated run (`<staging>\jobs.json`).
const APPLY_JOBS: &str = "--apply-jobs";
/// The same jobs, sent one at a time over setup's pipe (`jobpipe`).
const SERVE_JOBS: &str = "--serve-jobs";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperCommand {
    Apply {
        request: ApplyRequest,
        /// Interactive only.
        restart_executable: Option<PathBuf>,
        parent_pid: Option<u32>,
        data_dir: Option<PathBuf>,
        /// "Update and play": reported in the result file when the update succeeds.
        play_after: bool,
        /// Run the staged Visual C++ runtime after the files committed (interactive only).
        runtime: Option<RuntimeAction>,
        /// A repair: a leftover journal that cannot be used is set aside instead of stopping
        /// the update (`--set-aside-journal`, interactive only).
        set_aside_journal: bool,
    },
    /// Only the Visual C++ runtime, from `<staging>\runtime\`.
    InstallRuntime {
        staging: PathBuf,
        action: RuntimeAction,
        restart_executable: PathBuf,
        parent_pid: u32,
        data_dir: Option<PathBuf>,
    },
    Recover {
        target: PathBuf,
        documents: PathBuf,
        restart_executable: Option<PathBuf>,
        data_dir: Option<PathBuf>,
    },
    /// Setup's administrator jobs, listed in `<staging>\jobs.json`.
    ApplyJobs {
        staging: PathBuf,
        data_dir: Option<PathBuf>,
    },
    /// Setup's administrator jobs, sent over the pipe `pipe` by the launcher `parent_pid`.
    ServeJobs {
        staging: PathBuf,
        pipe: String,
        parent_pid: u32,
        data_dir: Option<PathBuf>,
    },
}

/// True when the first argument selects a helper mode (case-insensitive, as
/// `IsApplyUpdateInvocation`).
pub fn is_helper_invocation(args: &[OsString]) -> bool {
    args.first().is_some_and(|first| {
        let first = first.to_string_lossy();
        [
            APPLY_UPDATE,
            APPLY_INITIAL_SETUP,
            RECOVER_UPDATE,
            INSTALL_RUNTIME,
            APPLY_JOBS,
            SERVE_JOBS,
        ]
        .iter()
        .any(|mode| first.eq_ignore_ascii_case(mode))
    })
}

/// Mirrors `ParseOptions`: pairs with case-insensitive names, where the last value wins and a trailing odd argument is ignored.
fn parse_options(values: &[OsString]) -> HashMap<String, OsString> {
    let mut options = HashMap::new();
    for pair in values.as_chunks::<2>().0 {
        options.insert(pair[0].to_string_lossy().to_lowercase(), pair[1].clone());
    }
    options
}

/// `GetRequiredOption`: present and not blank.
fn required(options: &HashMap<String, OsString>, name: &str) -> Result<OsString, UpdateError> {
    options
        .get(name)
        .filter(|v| !v.to_string_lossy().trim().is_empty())
        .cloned()
        .ok_or_else(|| invalid(format!("Missing updater option: {name}")))
}

fn parse_bool(value: &OsStr) -> Option<bool> {
    let value = value.to_string_lossy();
    let value = value.trim();
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// An optional boolean option: absent or not a boolean `true` is false.
fn flag(options: &HashMap<String, OsString>, name: &str) -> bool {
    options
        .get(name)
        .and_then(|value| parse_bool(value))
        .unwrap_or(false)
}

fn parse_pid(value: &OsStr) -> Result<u32, UpdateError> {
    value
        .to_string_lossy()
        .trim()
        .parse::<u32>()
        .map_err(|_| invalid("The parent process id is invalid."))
}

fn optional_path(options: &HashMap<String, OsString>, name: &str) -> Option<PathBuf> {
    options
        .get(name)
        .filter(|v| !v.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
}

pub fn parse(args: &[OsString]) -> Result<HelperCommand, UpdateError> {
    let Some(first) = args.first().map(|a| a.to_string_lossy().into_owned()) else {
        return Err(invalid("No helper mode was given."));
    };
    if first == APPLY_INITIAL_SETUP {
        // `ApplyInitialGameUpdateAsync`: strict shape.
        let options = parse_options(&args[1..]);
        let allowed = [
            "--staging",
            "--target",
            "--documents",
            "--version",
            "--install-eac",
        ];
        let exact_names = args[1..]
            .as_chunks::<2>()
            .0
            .iter()
            .all(|pair| allowed.contains(&pair[0].to_string_lossy().as_ref()));
        if args.len() != 11 || options.len() != allowed.len() || !exact_names {
            return Err(invalid("The tracked game setup options are invalid."));
        }
        let install_eac = parse_bool(&required(&options, "--install-eac")?)
            .ok_or_else(|| invalid("The tracked game setup choices are invalid."))?;
        return Ok(HelperCommand::Apply {
            request: ApplyRequest {
                staging: required(&options, "--staging")?.into(),
                target: required(&options, "--target")?.into(),
                documents: required(&options, "--documents")?.into(),
                version: required(&options, "--version")?
                    .to_string_lossy()
                    .into_owned(),
                install_eac,
                // The tracked setup has no EOS P2P argument, because setup's choice reaches the client through client.json and Easy Anti-Cheat keeps the plugin anyway.
                install_eos: false,
                mode: Mode::Tracked,
            },
            restart_executable: None,
            parent_pid: None,
            data_dir: None,
            play_after: false,
            runtime: None,
            set_aside_journal: false,
        });
    }
    let options = parse_options(&args[1..]);
    if first.eq_ignore_ascii_case(APPLY_UPDATE) {
        let parent_pid = parse_pid(&required(&options, "--parent-pid")?)?;
        return Ok(HelperCommand::Apply {
            request: ApplyRequest {
                staging: required(&options, "--staging")?.into(),
                target: required(&options, "--target")?.into(),
                documents: required(&options, "--documents")?.into(),
                version: required(&options, "--version")?
                    .to_string_lossy()
                    .into_owned(),
                // Interactive: anything but "true" is false.
                install_eac: parse_bool(&required(&options, "--install-eac")?).unwrap_or(false),
                // Absent in command lines from launchers before EOS P2P.
                install_eos: flag(&options, "--install-eos"),
                mode: Mode::Interactive,
            },
            restart_executable: Some(required(&options, "--restart-executable")?.into()),
            parent_pid: Some(parent_pid),
            data_dir: optional_path(&options, "--data-dir"),
            play_after: flag(&options, "--play-after"),
            // An unknown value means no runtime step (never a guess).
            runtime: options
                .get("--runtime-action")
                .and_then(|value| RuntimeAction::parse(&value.to_string_lossy())),
            // Absent in every plain update and in launchers before it.
            set_aside_journal: flag(&options, "--set-aside-journal"),
        });
    }
    if first.eq_ignore_ascii_case(INSTALL_RUNTIME) {
        let pid = required(&options, "--parent-pid")?;
        let action = required(&options, "--action")?;
        return Ok(HelperCommand::InstallRuntime {
            staging: required(&options, "--staging")?.into(),
            action: RuntimeAction::parse(&action.to_string_lossy())
                .ok_or_else(|| invalid("The runtime action is invalid."))?,
            restart_executable: required(&options, "--restart-executable")?.into(),
            parent_pid: parse_pid(&pid)?,
            data_dir: optional_path(&options, "--data-dir"),
        });
    }
    if first.eq_ignore_ascii_case(APPLY_JOBS) {
        return Ok(HelperCommand::ApplyJobs {
            staging: required(&options, "--staging")?.into(),
            data_dir: optional_path(&options, "--data-dir"),
        });
    }
    if first.eq_ignore_ascii_case(SERVE_JOBS) {
        let pipe = required(&options, "--pipe")?.to_string_lossy().into_owned();
        if !crate::updater::jobpipe::is_pipe_name(&pipe) {
            return Err(invalid("The setup pipe name is invalid."));
        }
        return Ok(HelperCommand::ServeJobs {
            staging: required(&options, "--staging")?.into(),
            pipe,
            parent_pid: parse_pid(&required(&options, "--parent-pid")?)?,
            data_dir: optional_path(&options, "--data-dir"),
        });
    }
    if first.eq_ignore_ascii_case(RECOVER_UPDATE) {
        return Ok(HelperCommand::Recover {
            target: required(&options, "--target")?.into(),
            documents: required(&options, "--documents")?.into(),
            restart_executable: optional_path(&options, "--restart-executable"),
            data_dir: optional_path(&options, "--data-dir"),
        });
    }
    Err(invalid(format!("Unknown helper mode {first}")))
}

/// `CreateApplyStartInfo` (interactive): the argument list for `--apply-update`.
pub fn apply_arguments(
    request: &ApplyRequest,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
    play_after: bool,
) -> Vec<OsString> {
    apply_arguments_with_runtime(
        request,
        restart_executable,
        parent_pid,
        data_dir,
        play_after,
        None,
    )
}

/// `apply_arguments` plus the optional `--runtime-action` pair, appended last so the base
/// argument list keeps its shape.
pub fn apply_arguments_with_runtime(
    request: &ApplyRequest,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
    play_after: bool,
    runtime: Option<RuntimeAction>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![APPLY_UPDATE.into()];
    let mut add = |name: &str, value: OsString| {
        args.push(name.into());
        args.push(value);
    };
    add("--staging", request.staging.clone().into());
    add("--target", request.target.clone().into());
    add("--documents", request.documents.clone().into());
    add("--version", request.version.clone().into());
    add(
        "--install-eac",
        if request.install_eac { "True" } else { "False" }.into(),
    );
    add(
        "--install-eos",
        if request.install_eos { "True" } else { "False" }.into(),
    );
    add("--restart-executable", restart_executable.into());
    add("--parent-pid", parent_pid.to_string().into());
    if let Some(dir) = data_dir {
        add("--data-dir", dir.into());
    }
    if play_after {
        add("--play-after", "True".into());
    }
    if let Some(action) = runtime {
        add("--runtime-action", action.as_str().into());
    }
    args
}

/// The optional `--set-aside-journal True` pair a repair appends to the `--apply-update`
/// arguments (after everything else, so the base list keeps its shape).
pub fn set_aside_journal_arguments() -> [OsString; 2] {
    ["--set-aside-journal".into(), "True".into()]
}

pub fn install_runtime_arguments(
    staging: &Path,
    action: RuntimeAction,
    restart_executable: &Path,
    parent_pid: u32,
    data_dir: Option<&Path>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![INSTALL_RUNTIME.into()];
    args.extend(["--staging".into(), staging.into()]);
    args.extend(["--action".into(), action.as_str().into()]);
    args.extend(["--restart-executable".into(), restart_executable.into()]);
    args.extend(["--parent-pid".into(), parent_pid.to_string().into()]);
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    args
}

/// `--apply-jobs` arguments: only the staging folder (the jobs are in its `jobs.json`).
pub fn apply_jobs_arguments(staging: &Path, data_dir: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![APPLY_JOBS.into()];
    args.extend(["--staging".into(), staging.into()]);
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    args
}

pub fn serve_jobs_arguments(
    staging: &Path,
    pipe: &str,
    parent_pid: u32,
    data_dir: Option<&Path>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![SERVE_JOBS.into()];
    args.extend(["--staging".into(), staging.into()]);
    args.extend(["--pipe".into(), pipe.into()]);
    args.extend(["--parent-pid".into(), parent_pid.to_string().into()]);
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    args
}

pub fn recover_arguments(
    target: &Path,
    documents: &Path,
    restart_executable: Option<&Path>,
    data_dir: Option<&Path>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![RECOVER_UPDATE.into()];
    args.extend(["--target".into(), target.into()]);
    args.extend(["--documents".into(), documents.into()]);
    if let Some(exe) = restart_executable {
        args.extend(["--restart-executable".into(), exe.into()]);
    }
    if let Some(dir) = data_dir {
        args.extend(["--data-dir".into(), dir.into()]);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    fn request() -> ApplyRequest {
        ApplyRequest {
            staging: PathBuf::from(r"C:\L\Updates\240117-ab"),
            target: PathBuf::from(r"C:\Games\Zero Hour"),
            documents: PathBuf::from(
                r"C:\Users\A B\Documents\Command and Conquer Generals Zero Hour Data",
            ),
            version: "240117".into(),
            install_eac: false,
            install_eos: false,
            mode: Mode::Interactive,
        }
    }

    #[test]
    fn apply_arguments_round_trip() {
        let args = apply_arguments(
            &request(),
            Path::new(r"C:\L\genonline_launcher.exe"),
            42,
            None,
            false,
        );
        assert_eq!(args.len(), 17);
        assert!(is_helper_invocation(&args));
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::Apply {
                request: request(),
                restart_executable: Some(PathBuf::from(r"C:\L\genonline_launcher.exe")),
                parent_pid: Some(42),
                data_dir: None,
                play_after: false,
                runtime: None,
                set_aside_journal: false,
            }
        );
        let with_dir = apply_arguments(
            &request(),
            Path::new("E"),
            1,
            Some(Path::new(r"D:\s")),
            false,
        );
        assert_eq!(with_dir.len(), 19);
        let HelperCommand::Apply { data_dir, .. } = parse(&with_dir).unwrap() else {
            panic!()
        };
        assert_eq!(data_dir, Some(PathBuf::from(r"D:\s")));
    }

    #[test]
    fn the_repair_asks_the_helper_to_set_an_unusable_journal_aside() {
        let exe = Path::new(r"C:\L\genonline_launcher.exe");
        let plain = apply_arguments(&request(), exe, 42, None, false);
        let HelperCommand::Apply {
            set_aside_journal, ..
        } = parse(&plain).unwrap()
        else {
            panic!()
        };
        // Absent (every launcher before it, and every plain update): off.
        assert!(!set_aside_journal);
        let mut repair = plain.clone();
        repair.extend(set_aside_journal_arguments());
        let HelperCommand::Apply {
            set_aside_journal,
            request: parsed,
            ..
        } = parse(&repair).unwrap()
        else {
            panic!()
        };
        assert!(set_aside_journal);
        assert_eq!(parsed, request());
        // The tracked setup never sets anything aside.
        let tracked = os(&[
            APPLY_INITIAL_SETUP,
            "--staging",
            r"C:\S",
            "--target",
            r"C:\T",
            "--documents",
            r"C:\D\Command and Conquer Generals Zero Hour Data",
            "--version",
            "1",
            "--install-eac",
            "False",
        ]);
        let HelperCommand::Apply {
            set_aside_journal, ..
        } = parse(&tracked).unwrap()
        else {
            panic!()
        };
        assert!(!set_aside_journal);
    }

    #[test]
    fn the_eos_p2p_choice_round_trips_and_defaults_to_off() {
        let exe = Path::new(r"C:\L\genonline_launcher.exe");
        for install_eos in [true, false] {
            let request = ApplyRequest {
                install_eos,
                ..request()
            };
            let args = apply_arguments(&request, exe, 42, None, false);
            let at = args.iter().position(|a| a == "--install-eos").unwrap();
            assert_eq!(args[at + 1], if install_eos { "True" } else { "False" });
            let HelperCommand::Apply {
                request: parsed, ..
            } = parse(&args).unwrap()
            else {
                panic!()
            };
            assert_eq!(parsed, request);
            assert!(!parsed.install_eac);
        }
        // A launcher from before the switch omits the argument: EOS P2P is not forced on.
        let old = os(&[
            APPLY_UPDATE,
            "--staging",
            "S",
            "--target",
            "T",
            "--documents",
            "D",
            "--version",
            "V",
            "--install-eac",
            "True",
            "--restart-executable",
            "E",
            "--parent-pid",
            "7",
        ]);
        let HelperCommand::Apply { request, .. } = parse(&old).unwrap() else {
            panic!()
        };
        assert!(request.install_eac);
        assert!(!request.install_eos);
    }

    #[test]
    fn update_and_play_is_carried_by_an_optional_argument() {
        let exe = Path::new(r"C:\L\genonline_launcher.exe");
        let plain = apply_arguments(&request(), exe, 42, None, false);
        assert!(!plain.iter().any(|a| a == "--play-after"));
        let HelperCommand::Apply { play_after, .. } = parse(&plain).unwrap() else {
            panic!()
        };
        assert!(!play_after);
        // Asked for: the pair is appended, so the base argument list keeps its shape.
        let play = apply_arguments(&request(), exe, 42, Some(Path::new(r"D:\s")), true);
        assert_eq!(play.len(), 21);
        assert_eq!(&play[play.len() - 2..], ["--play-after", "True"]);
        let HelperCommand::Apply {
            play_after,
            data_dir,
            ..
        } = parse(&play).unwrap()
        else {
            panic!()
        };
        assert!(play_after);
        assert_eq!(data_dir, Some(PathBuf::from(r"D:\s")));
        // Anything but a boolean true means no (lenient like the other interactive options).
        let mut odd = play.clone();
        let last = odd.len() - 1;
        odd[last] = "maybe".into();
        let HelperCommand::Apply { play_after, .. } = parse(&odd).unwrap() else {
            panic!()
        };
        assert!(!play_after);
    }

    #[test]
    fn interactive_parsing_is_lenient_like_csharp() {
        let args = os(&[
            "--APPLY-UPDATE",
            "--Staging",
            "S",
            "--target",
            "T",
            "--documents",
            "D",
            "--version",
            "V",
            "--install-eac",
            " TRUE ",
            "--restart-executable",
            "E",
            "--parent-pid",
            "7",
            "--target",
            "T2",
            "dangling",
        ]);
        let HelperCommand::Apply {
            request,
            parent_pid,
            ..
        } = parse(&args).unwrap()
        else {
            panic!()
        };
        assert_eq!(request.target, PathBuf::from("T2"));
        assert!(request.install_eac);
        assert_eq!(parent_pid, Some(7));
        let mut bad_bool = args.clone();
        bad_bool[10] = "yes".into();
        let HelperCommand::Apply { request, .. } = parse(&bad_bool).unwrap() else {
            panic!()
        };
        assert!(!request.install_eac);
        let mut missing = args.clone();
        missing[6] = " ".into();
        assert!(parse(&missing).is_err());
        let mut bad_pid = args;
        bad_pid[14] = "x".into();
        assert!(parse(&bad_pid).is_err());
    }

    #[test]
    fn tracked_parsing_is_strict() {
        let good = os(&[
            APPLY_INITIAL_SETUP,
            "--staging",
            "S",
            "--target",
            "T",
            "--documents",
            "D",
            "--version",
            "V",
            "--install-eac",
            "False",
        ]);
        let HelperCommand::Apply {
            request,
            restart_executable,
            ..
        } = parse(&good).unwrap()
        else {
            panic!()
        };
        assert_eq!(request.mode, Mode::Tracked);
        assert_eq!(restart_executable, None);
        let mut extra = good.clone();
        extra.extend(os(&["--parent-pid", "1"]));
        assert!(parse(&extra).is_err());
        let mut wrong_case = good.clone();
        wrong_case[1] = "--Staging".into();
        assert!(parse(&wrong_case).is_err());
        let mut duplicate = good.clone();
        duplicate[3] = "--staging".into();
        assert!(parse(&duplicate).is_err());
        let mut bad_bool = good.clone();
        bad_bool[10] = "maybe".into();
        assert!(parse(&bad_bool).is_err());
        // The mode name itself is compared exactly.
        let mut upper = good;
        upper[0] = "--APPLY-INITIAL-GAME-SETUP".into();
        assert!(parse(&upper).is_err());
    }

    #[test]
    fn the_runtime_action_is_an_optional_pair_of_the_apply_arguments() {
        let exe = Path::new(r"C:\L\genonline_launcher.exe");
        let plain = apply_arguments(&request(), exe, 42, None, false);
        assert!(!plain.iter().any(|a| a == "--runtime-action"));
        let HelperCommand::Apply { runtime, .. } = parse(&plain).unwrap() else {
            panic!()
        };
        assert_eq!(runtime, None);
        let with = apply_arguments_with_runtime(
            &request(),
            exe,
            42,
            Some(Path::new(r"D:\s")),
            true,
            Some(RuntimeAction::Install),
        );
        assert_eq!(&with[with.len() - 2..], ["--runtime-action", "install"]);
        let HelperCommand::Apply {
            runtime,
            play_after,
            data_dir,
            ..
        } = parse(&with).unwrap()
        else {
            panic!()
        };
        assert_eq!(runtime, Some(RuntimeAction::Install));
        assert!(play_after);
        assert_eq!(data_dir, Some(PathBuf::from(r"D:\s")));
        // An unknown action means no runtime step, never a guess. The tracked mode has none.
        let mut odd = with;
        let last = odd.len() - 1;
        odd[last] = "uninstall".into();
        let HelperCommand::Apply { runtime, .. } = parse(&odd).unwrap() else {
            panic!()
        };
        assert_eq!(runtime, None);
    }

    #[test]
    fn install_runtime_arguments_round_trip() {
        let args = install_runtime_arguments(
            Path::new(r"C:\L\Updates\runtime-ab"),
            RuntimeAction::Repair,
            Path::new(r"C:\L\genonline_launcher.exe"),
            42,
            Some(Path::new(r"D:\s")),
        );
        assert!(is_helper_invocation(&args));
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::InstallRuntime {
                staging: PathBuf::from(r"C:\L\Updates\runtime-ab"),
                action: RuntimeAction::Repair,
                restart_executable: PathBuf::from(r"C:\L\genonline_launcher.exe"),
                parent_pid: 42,
                data_dir: Some(PathBuf::from(r"D:\s")),
            }
        );
        // The installer path and its hashes are never arguments.
        assert!(!args.iter().any(|a| a.to_string_lossy().contains("sha")));
        let without_dir = install_runtime_arguments(
            Path::new("S"),
            RuntimeAction::Install,
            Path::new("E"),
            1,
            None,
        );
        assert_eq!(without_dir.len(), 9);
        // Every option is required, and the action and the pid must be valid.
        for index in [2, 4, 6, 8] {
            let mut blank = without_dir.clone();
            blank[index] = " ".into();
            assert!(parse(&blank).is_err(), "{index}");
        }
        let mut bad_action = without_dir.clone();
        bad_action[4] = "uninstall".into();
        assert!(parse(&bad_action).is_err());
        let mut bad_pid = without_dir;
        bad_pid[8] = "x".into();
        assert!(parse(&bad_pid).is_err());
    }

    #[test]
    fn recover_arguments_round_trip() {
        let args = recover_arguments(Path::new("T"), Path::new("D"), Some(Path::new("E")), None);
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::Recover {
                target: "T".into(),
                documents: "D".into(),
                restart_executable: Some("E".into()),
                data_dir: None,
            }
        );
        assert!(!is_helper_invocation(&os(&["-win"])));
        assert!(!is_helper_invocation(&[]));
    }

    #[test]
    fn apply_jobs_arguments_round_trip() {
        let staging = Path::new(r"C:\L\Updates\setup-ab");
        let args = apply_jobs_arguments(staging, Some(Path::new(r"C:\Sand box")));
        assert_eq!(
            args,
            os(&[
                "--apply-jobs",
                "--staging",
                r"C:\L\Updates\setup-ab",
                "--data-dir",
                r"C:\Sand box"
            ])
        );
        assert!(is_helper_invocation(&args));
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::ApplyJobs {
                staging: staging.into(),
                data_dir: Some(r"C:\Sand box".into()),
            }
        );
        // The staging folder is required and nothing else is taken from the command line.
        assert!(parse(&os(&["--apply-jobs"])).is_err());
        assert_eq!(
            parse(&apply_jobs_arguments(staging, None)).unwrap(),
            HelperCommand::ApplyJobs {
                staging: staging.into(),
                data_dir: None,
            }
        );
    }

    #[test]
    fn the_existing_modes_parse_as_before() {
        // --install-runtime keeps its shape (used by the home and Troubleshooting).
        let args = install_runtime_arguments(
            Path::new(r"C:\U\runtime-1"),
            RuntimeAction::Install,
            Path::new(r"C:\L\genonline_launcher.exe"),
            5,
            None,
        );
        assert!(matches!(
            parse(&args).unwrap(),
            HelperCommand::InstallRuntime { parent_pid: 5, .. }
        ));
        assert!(matches!(
            parse(&recover_arguments(
                Path::new(r"C:\G"),
                Path::new(r"C:\D"),
                None,
                None
            ))
            .unwrap(),
            HelperCommand::Recover { .. }
        ));
        assert!(parse(&os(&["--apply-everything"])).is_err());
    }

    const PIPE: &str = r"\\.\pipe\GeneralsOnline-setup-0123456789abcdef0123456789abcdef";

    #[test]
    fn serve_jobs_arguments_round_trip() {
        let staging = Path::new(r"C:\L\Updates\setup-ab");
        let args = serve_jobs_arguments(staging, PIPE, 4242, Some(Path::new(r"C:\Sand box")));
        assert_eq!(
            args,
            os(&[
                "--serve-jobs",
                "--staging",
                r"C:\L\Updates\setup-ab",
                "--pipe",
                PIPE,
                "--parent-pid",
                "4242",
                "--data-dir",
                r"C:\Sand box"
            ])
        );
        assert!(is_helper_invocation(&args));
        assert_eq!(
            parse(&args).unwrap(),
            HelperCommand::ServeJobs {
                staging: staging.into(),
                pipe: PIPE.into(),
                parent_pid: 4242,
                data_dir: Some(r"C:\Sand box".into()),
            }
        );
        // Every option is required, and the pipe must be a setup pipe name, never another path.
        for bad in [
            os(&["--serve-jobs", "--staging", r"C:\S", "--pipe", PIPE]),
            os(&["--serve-jobs", "--pipe", PIPE, "--parent-pid", "1"]),
            os(&["--serve-jobs", "--staging", r"C:\S", "--parent-pid", "1"]),
            os(&[
                "--serve-jobs",
                "--staging",
                r"C:\S",
                "--pipe",
                PIPE,
                "--parent-pid",
                "x",
            ]),
            os(&[
                "--serve-jobs",
                "--staging",
                r"C:\S",
                "--pipe",
                r"\\.\pipe\anything",
                "--parent-pid",
                "1",
            ]),
            os(&[
                "--serve-jobs",
                "--staging",
                r"C:\S",
                "--pipe",
                r"C:\Games\Zero Hour\evil.exe",
                "--parent-pid",
                "1",
            ]),
        ] {
            assert!(parse(&bad).is_err(), "{bad:?}");
        }
    }
}
