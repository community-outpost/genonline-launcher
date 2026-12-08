//! Command line parsing and the run mode.

use genonline_launcher::{
    launcher::{app_state::Game, uninstall},
    settings::json::Channel,
    updater::{helper, selfupdate},
};
use std::{ffi::OsString, path::PathBuf};

pub(crate) struct Cli {
    pub(crate) data_dir: Option<PathBuf>,
    /// `--game`: the game the window opens on.
    pub(crate) game: Option<Game>,
    /// `--channel`: the channel the window opens on.
    pub(crate) channel: Option<Channel>,
    /// `--play`: start the game once the home offers Play.
    pub(crate) play: bool,
    /// Everything except the launcher's own switches, forwarded to the game verbatim.
    pub(crate) game_args: Vec<OsString>,
}

pub(crate) fn parse_cli(args: Vec<OsString>) -> Result<Cli, String> {
    let mut data_dir = None;
    let mut game = None;
    let mut channel = None;
    let mut play = false;
    let mut game_args = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--data-dir" {
            let path = iter
                .next()
                .ok_or("--data-dir needs an absolute, dedicated scratch directory")?;
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err("--data-dir must be an absolute, dedicated scratch directory".into());
            }
            data_dir = Some(path);
        } else if arg == "--game" {
            game = Some(match iter.next().as_ref().and_then(|v| v.to_str()) {
                Some("zerohour") => Game::ZeroHour,
                Some("generals") => Game::Generals,
                _ => return Err("--game must be zerohour or generals".into()),
            });
        } else if arg == "--channel" {
            channel = Some(match iter.next().as_ref().and_then(|v| v.to_str()) {
                Some("live") => Channel::Live,
                Some("test") => Channel::Test,
                _ => return Err("--channel must be live or test".into()),
            });
        } else if arg == "--play" {
            play = true;
        } else {
            game_args.push(arg);
        }
    }
    Ok(Cli {
        data_dir,
        game,
        channel,
        play,
        game_args,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The elevated update or setup helper: no window.
    Helper,
    /// `--uninstall`: unelevated, no launcher window.
    Uninstall,
    /// `--replace-launcher`: the staged new launcher puts itself in place
    /// of the installed one, and it runs unelevated without a window.
    ReplaceLauncher,
    Launcher,
}

pub(crate) fn mode(args: &[OsString]) -> Mode {
    if helper::is_helper_invocation(args) {
        Mode::Helper
    } else if uninstall::is_invocation(args) {
        Mode::Uninstall
    } else if selfupdate::is_replace_invocation(args) {
        Mode::ReplaceLauncher
    } else {
        Mode::Launcher
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn data_dir_is_extracted_and_everything_else_is_forwarded() {
        let cli = parse_cli(args(&["-win", "--data-dir", "C:\\scratch", "-xres", "800"])).unwrap();
        assert_eq!(cli.data_dir, Some(PathBuf::from("C:\\scratch")));
        assert_eq!(cli.game_args, args(&["-win", "-xres", "800"]));
        assert!(parse_cli(args(&[])).unwrap().data_dir.is_none());
    }

    #[test]
    fn the_arguments_choose_the_mode() {
        assert_eq!(
            mode(&args(&["--serve-jobs", "--staging", r"C:\s"])),
            Mode::Helper
        );
        assert_eq!(mode(&args(&["--uninstall"])), Mode::Uninstall);
        assert_eq!(
            mode(&args(&[
                "--data-dir",
                r"C:\scratch",
                "--uninstall",
                "--silent"
            ])),
            Mode::Uninstall
        );
        assert_eq!(
            mode(&args(&["--replace-launcher", "--parent-pid", "42"])),
            Mode::ReplaceLauncher
        );
        // Only as the first argument, so a game argument can never replace the launcher.
        assert_eq!(mode(&args(&["-win", "--replace-launcher"])), Mode::Launcher);
        assert_eq!(mode(&args(&[])), Mode::Launcher);
        assert_eq!(
            mode(&args(&[
                "-win",
                "--data-dir",
                r"C:\scratch",
                "-xres",
                "800"
            ])),
            Mode::Launcher
        );
    }

    #[test]
    fn game_is_extracted_and_checked() {
        let cli = parse_cli(args(&["--game", "generals", "-win"])).unwrap();
        assert_eq!(cli.game, Some(Game::Generals));
        assert_eq!(cli.game_args, args(&["-win"]));
        assert_eq!(
            parse_cli(args(&["--game", "zerohour"])).unwrap().game,
            Some(Game::ZeroHour)
        );
        assert!(parse_cli(args(&[])).unwrap().game.is_none());
        assert!(parse_cli(args(&["--game", "ZeroHour"])).is_err());
        assert!(parse_cli(args(&["--game"])).is_err());
    }

    #[test]
    fn channel_is_extracted_and_checked() {
        let cli = parse_cli(args(&["--channel", "test", "-win"])).unwrap();
        assert_eq!(cli.channel, Some(Channel::Test));
        assert_eq!(cli.game_args, args(&["-win"]));
        assert_eq!(
            parse_cli(args(&["--channel", "live"])).unwrap().channel,
            Some(Channel::Live)
        );
        assert!(parse_cli(args(&[])).unwrap().channel.is_none());
        assert!(parse_cli(args(&["--channel", "prod"])).is_err());
        assert!(parse_cli(args(&["--channel"])).is_err());
    }

    #[test]
    fn play_is_extracted() {
        let cli = parse_cli(args(&["-win", "--play"])).unwrap();
        assert!(cli.play);
        assert_eq!(cli.game_args, args(&["-win"]));
        assert!(!parse_cli(args(&[])).unwrap().play);
    }

    #[test]
    fn other_arguments_are_forwarded_in_order() {
        let cli = parse_cli(args(&[
            "--game",
            "zerohour",
            "-settings",
            r"D:\Mods\my mod.json",
            "--channel",
            "test",
            "--play",
            "-win",
            "--unknown",
        ]))
        .unwrap();
        assert_eq!(
            cli.game_args,
            args(&["-settings", r"D:\Mods\my mod.json", "-win", "--unknown"])
        );
    }

    #[test]
    fn data_dir_must_be_absolute_and_present() {
        assert!(parse_cli(args(&["--data-dir", "relative"])).is_err());
        assert!(parse_cli(args(&["--data-dir"])).is_err());
    }
}
