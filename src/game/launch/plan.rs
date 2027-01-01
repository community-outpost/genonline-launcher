//! Launch planning: which executable starts and with which arguments.

use super::options::{LaunchOptions, build_args, eq_ci};
use crate::{
    game::detect::Game,
    platform::anticheat_runtime::ProtectedStart,
    settings::{client::service_folder_overlay, json::ANTICHEAT_EOS},
};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchPlan {
    pub exe_name: String,
    pub exe_path: PathBuf,
    pub working_dir: PathBuf,
    pub args: Vec<OsString>,
    pub easy_anticheat: bool,
    /// Easy Anti-Cheat is on but its service is not installed, so the plain client starts.
    pub eac_unavailable: bool,
    pub offline: bool,
    pub windowed: bool,
    /// The client was told it may ask for a relaunch ([`super::RELAUNCH_EXIT_CODE`]).
    pub relaunch: bool,
}

#[derive(Debug)]
pub enum LaunchError {
    /// The chosen executable is not in the game folder (for example before the first update).
    ExecutableMissing(String),
    /// Easy Anti-Cheat was installed but Windows has not restarted yet.
    RestartRequired(String),
    Spawn(io::Error),
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ExecutableMissing(name) => write!(f, "{name} was not found in the game folder"),
            Self::RestartRequired(component) => {
                write!(
                    f,
                    "Windows must restart before {component} protected play is available"
                )
            }
            Self::Spawn(e) => write!(f, "The game process did not start: {e}"),
        }
    }
}

impl std::error::Error for LaunchError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EacLauncherFile {
    pub name: String,
    pub present: bool,
}

/// What a launch of the client in a game folder needs.
pub struct GameLaunchInputs<'a> {
    pub game: Game,
    /// The game folder: the client folder and the EAC root.
    pub game_folder: &'a Path,
    /// The retail game folder, passed with `-setCwd`.
    pub retail_dir: &'a Path,
    /// settings.client.json `plugins.anticheat`: `genonline_eos` (Easy Anti-Cheat) or empty.
    pub anticheat: &'a str,
    /// How this system starts a protected game, `None` when it has no Easy Anti-Cheat.
    pub protected_start: Option<ProtectedStart>,
    /// Easy Anti-Cheat can protect a start on this machine: its service is installed, or the
    /// system needs none.
    pub eac_installed: bool,
    /// The launcher's `genonline` folder, which holds the settings.client.json the client reads.
    pub service_folder: &'a Path,
    /// Per launch overlays of settings.client.json, each a file path or inline JSON, passed
    /// with `-settings` in this order (later ones win). The client leaves their keys out of
    /// every save.
    pub overlays: &'a [String],
    /// Arguments the launcher itself received, forwarded verbatim and first.
    pub incoming_args: &'a [OsString],
    pub options: LaunchOptions,
    /// Offline play starts the plain client, without Easy Anti-Cheat.
    pub offline: bool,
    /// The component name when a Windows restart is pending.
    pub pending_restart: Option<String>,
    /// The launcher starts this launch again when the client exits with
    /// [`super::RELAUNCH_EXIT_CODE`], and the service folder overlay says so.
    pub relaunch: bool,
}

/// The launch: with Easy Anti-Cheat on, online and able to protect a start, the bootstrapper of
/// the protected start with its own arguments first (it forwards the rest), otherwise
/// `genonline_<game>` from the same folder. Arguments: the forwarded ones, then
/// `-setCwd <retail folder>` unless already given, then `-settings` with the service folder,
/// then one `-settings <overlay>` per overlay, then [`build_args`] (`-win`, `-xres`, `-yres`).
///
/// The working directory is the retail game folder. The Easy Anti-Cheat launcher resolves its
/// `executable` against its own folder, not the working directory, and the game resolves its
/// data through `-setCwd`.
pub fn plan_game_launch(inputs: &GameLaunchInputs<'_>) -> Result<LaunchPlan, LaunchError> {
    let wants_eac = !inputs.offline && inputs.anticheat.eq_ignore_ascii_case(ANTICHEAT_EOS);
    let protected = inputs
        .protected_start
        .as_ref()
        .filter(|_| wants_eac && inputs.eac_installed);
    let easy_anticheat = protected.is_some();
    if easy_anticheat && let Some(component) = &inputs.pending_restart {
        return Err(LaunchError::RestartRequired(component.clone()));
    }
    let (program, mut args) = match protected {
        Some(start) => (start.program.clone(), start.args.clone()),
        None => (PathBuf::from(inputs.game.client_exe()), Vec::new()),
    };
    let exe_name = program.to_string_lossy().into_owned();
    let exe_path = inputs.game_folder.join(&program);
    if !exe_path.is_file() {
        return Err(LaunchError::ExecutableMissing(exe_name));
    }
    let incoming = inputs.incoming_args;
    args.extend_from_slice(incoming);
    if !incoming.iter().any(|a| eq_ci(a, "-setCwd")) {
        args.push("-setCwd".into());
        args.push(inputs.retail_dir.as_os_str().to_owned());
    }
    args.push("-settings".into());
    args.push(service_folder_overlay(inputs.service_folder, inputs.relaunch).into());
    for overlay in inputs.overlays {
        args.push("-settings".into());
        args.push(overlay.into());
    }
    Ok(LaunchPlan {
        exe_name,
        exe_path,
        working_dir: inputs.retail_dir.to_path_buf(),
        args: build_args(&args, &inputs.options),
        easy_anticheat,
        eac_unavailable: wants_eac && !easy_anticheat,
        offline: inputs.offline,
        windowed: inputs.options.windowed,
        relaunch: inputs.relaunch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::launch::testing::{opts, os};

    struct GameFixture {
        _root: tempfile::TempDir,
        folder: PathBuf,
        retail: PathBuf,
        service: PathBuf,
    }

    fn game_fixture(game: Game) -> GameFixture {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("genonline").join(game.machine_name());
        std::fs::create_dir_all(&folder).unwrap();
        for exe in [game.client_exe(), game.protected_exe()] {
            std::fs::write(folder.join(exe), "inert test fixture").unwrap();
        }
        let retail = root.path().join("Zero Hour");
        std::fs::create_dir_all(&retail).unwrap();
        let service = root.path().join("genonline");
        GameFixture {
            _root: root,
            folder,
            retail,
            service,
        }
    }

    fn game_inputs<'a>(
        fx: &'a GameFixture,
        anticheat: &'a str,
        overlays: &'a [String],
        args: &'a [OsString],
    ) -> GameLaunchInputs<'a> {
        GameLaunchInputs {
            game: Game::ZeroHour,
            game_folder: &fx.folder,
            retail_dir: &fx.retail,
            anticheat,
            protected_start: Some(ProtectedStart {
                program: Game::ZeroHour.protected_exe().into(),
                args: Vec::new(),
            }),
            eac_installed: true,
            service_folder: &fx.service,
            overlays,
            incoming_args: args,
            options: opts(),
            offline: false,
            pending_restart: None,
            relaunch: true,
        }
    }

    fn count(args: &[OsString], flag: &str) -> usize {
        args.iter().filter(|a| eq_ci(a, flag)).count()
    }

    #[test]
    fn eac_on_starts_the_protected_exe_and_off_the_plain_one() {
        let fx = game_fixture(Game::ZeroHour);
        let on = plan_game_launch(&game_inputs(&fx, "genonline_eos", &[], &[])).unwrap();
        assert_eq!(
            on.exe_path,
            fx.folder.join("genonline_zerohour_protected.exe")
        );
        assert!(on.easy_anticheat && !on.eac_unavailable);
        for anticheat in ["", "genonline_anticheat"] {
            let off = plan_game_launch(&game_inputs(&fx, anticheat, &[], &[])).unwrap();
            assert_eq!(off.exe_path, fx.folder.join(Game::ZeroHour.client_exe()));
            assert!(!off.easy_anticheat && !off.eac_unavailable);
        }
        let mut offline = game_inputs(&fx, "genonline_eos", &[], &[]);
        offline.offline = true;
        let plan = plan_game_launch(&offline).unwrap();
        assert_eq!(plan.exe_name, Game::ZeroHour.client_exe());
        assert!(!plan.eac_unavailable);
    }

    #[test]
    fn a_missing_eac_service_falls_back_and_says_so() {
        let fx = game_fixture(Game::ZeroHour);
        let mut inputs = game_inputs(&fx, "genonline_eos", &[], &[]);
        inputs.eac_installed = false;
        inputs.pending_restart = Some("EasyAntiCheat".into());
        let plan = plan_game_launch(&inputs).unwrap();
        assert_eq!(plan.exe_name, Game::ZeroHour.client_exe());
        assert!(plan.eac_unavailable && !plan.easy_anticheat);
    }

    #[test]
    fn a_bootstrapper_in_a_bundle_gets_its_own_arguments_before_the_game_arguments() {
        let fx = game_fixture(Game::ZeroHour);
        let program = PathBuf::from("start_protected_game.app/Contents/MacOS/start_protected_game");
        std::fs::create_dir_all(fx.folder.join(program.parent().unwrap())).unwrap();
        std::fs::write(fx.folder.join(&program), "inert test fixture").unwrap();
        let incoming = os(&["-foo"]);
        let mut inputs = game_inputs(&fx, "genonline_eos", &[], &incoming);
        inputs.protected_start = Some(ProtectedStart {
            program: program.clone(),
            args: os(&["-anticheat_settings=Settings_genonline_zerohour.json"]),
        });
        let plan = plan_game_launch(&inputs).unwrap();
        assert_eq!(plan.exe_path, fx.folder.join(&program));
        assert!(plan.easy_anticheat);
        let mut expected = os(&[
            "-anticheat_settings=Settings_genonline_zerohour.json",
            "-foo",
            "-setCwd",
        ]);
        expected.push(fx.retail.clone().into_os_string());
        expected.extend(os(&[
            "-settings",
            &service_folder_overlay(&fx.service, true),
        ]));
        expected.extend(os(&["-xres", "1920", "-yres", "1080"]));
        assert_eq!(plan.args, expected);
    }

    #[test]
    fn only_a_launch_that_relaunches_tells_the_client_so() {
        let fx = game_fixture(Game::ZeroHour);
        for relaunch in [true, false] {
            let mut inputs = game_inputs(&fx, "", &[], &[]);
            inputs.relaunch = relaunch;
            let plan = plan_game_launch(&inputs).unwrap();
            assert_eq!(plan.relaunch, relaunch);
            let at = plan.args.iter().position(|a| a == "-settings").unwrap();
            let overlay: serde_json::Value =
                serde_json::from_str(plan.args[at + 1].to_str().unwrap()).unwrap();
            assert_eq!(
                overlay.pointer("/launcher/relaunch"),
                relaunch.then_some(&serde_json::Value::Bool(true))
            );
        }
    }

    #[test]
    fn a_system_without_easy_anticheat_starts_the_client_and_says_so() {
        let fx = game_fixture(Game::ZeroHour);
        let mut inputs = game_inputs(&fx, "genonline_eos", &[], &[]);
        inputs.protected_start = None;
        inputs.pending_restart = Some("EasyAntiCheat".into());
        let plan = plan_game_launch(&inputs).unwrap();
        assert_eq!(plan.exe_name, Game::ZeroHour.client_exe());
        assert!(plan.eac_unavailable && !plan.easy_anticheat);
    }

    #[test]
    fn the_retail_folder_the_service_folder_and_the_overlays_are_passed_once_each_in_order() {
        let fx = game_fixture(Game::ZeroHour);
        let overlays = vec![
            r#"{"data":{"include":["a@1.gpk"]}}"#.to_owned(),
            "x.json".to_owned(),
        ];
        let incoming = os(&["-foo"]);
        let plan = plan_game_launch(&game_inputs(&fx, "", &overlays, &incoming)).unwrap();
        let mut expected = os(&["-foo", "-setCwd"]);
        expected.push(fx.retail.clone().into_os_string());
        expected.extend(os(&[
            "-settings",
            &service_folder_overlay(&fx.service, true),
        ]));
        expected.extend(os(&["-settings", &overlays[0], "-settings", "x.json"]));
        expected.extend(os(&["-xres", "1920", "-yres", "1080"]));
        assert_eq!(plan.args, expected);
        assert_eq!(plan.working_dir, fx.retail);
        assert!(
            !plan
                .args
                .iter()
                .any(|a| eq_ci(a, "-packs") || eq_ci(a, "-launcher-token"))
        );
    }

    #[test]
    fn an_incoming_set_cwd_is_not_duplicated_and_windowed_is_kept() {
        let fx = game_fixture(Game::ZeroHour);
        let incoming = os(&["-setCwd", r"D:\Elsewhere"]);
        let mut inputs = game_inputs(&fx, "", &[], &incoming);
        inputs.options.windowed = true;
        let plan = plan_game_launch(&inputs).unwrap();
        assert_eq!(count(&plan.args, "-setCwd"), 1);
        assert_eq!(count(&plan.args, "-win"), 1);
        assert!(plan.windowed);
    }

    #[test]
    fn generals_starts_the_generals_client_and_a_missing_exe_is_reported() {
        let fx = game_fixture(Game::Generals);
        let mut inputs = game_inputs(&fx, "", &[], &[]);
        inputs.game = Game::Generals;
        let plan = plan_game_launch(&inputs).unwrap();
        assert_eq!(plan.exe_path, fx.folder.join(Game::Generals.client_exe()));
        // The Zero Hour client is not in this folder.
        inputs.game = Game::ZeroHour;
        assert!(matches!(
            plan_game_launch(&inputs),
            Err(LaunchError::ExecutableMissing(name)) if name == Game::ZeroHour.client_exe()
        ));
    }

    #[test]
    fn a_pending_restart_blocks_only_a_protected_launch() {
        let fx = game_fixture(Game::ZeroHour);
        let mut inputs = game_inputs(&fx, "genonline_eos", &[], &[]);
        inputs.pending_restart = Some("EasyAntiCheat".into());
        assert!(matches!(
            plan_game_launch(&inputs),
            Err(LaunchError::RestartRequired(_))
        ));
        inputs.anticheat = "";
        assert!(plan_game_launch(&inputs).is_ok());
    }
}
