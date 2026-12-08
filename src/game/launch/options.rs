//! Resolution and windowing options and the arguments they add.

use crate::settings::{ini::IniValues, json::LauncherSettingsFile};
use std::ffi::{OsStr, OsString};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaunchOptions {
    pub windowed: bool,
    pub width: i32,
    pub height: i32,
}

pub(super) fn eq_ci(arg: &OsStr, flag: &str) -> bool {
    arg.to_str().is_some_and(|a| a.eq_ignore_ascii_case(flag))
}

impl LaunchOptions {
    /// `Resolution`, then the `-win`, `-xres` and `-yres` command-line overrides.
    pub fn resolve(
        launcher: &LauncherSettingsFile,
        ini: &IniValues,
        native: impl FnOnce() -> (i32, i32),
        args: &[OsString],
    ) -> Self {
        let (width, height) = launcher.saved_resolution().unwrap_or_else(native);
        let mut options = Self {
            windowed: launcher.windowed,
            width,
            height,
        };
        if let Some((w, h)) = ini.resolution() {
            options.width = w;
            options.height = h;
        }
        options.apply_args(args);
        options
    }

    pub fn apply_args(&mut self, args: &[OsString]) {
        let mut index = 0;
        while index < args.len() {
            let arg = args[index].as_os_str();
            let next = args.get(index + 1).and_then(|a| a.to_str());
            if eq_ci(arg, "-win") {
                self.windowed = true;
            } else if eq_ci(arg, "-xres") {
                if let Some(width) = next.and_then(|v| v.trim().parse().ok()) {
                    self.width = width;
                }
            } else if eq_ci(arg, "-yres")
                && let Some(height) = next.and_then(|v| v.trim().parse().ok())
            {
                self.height = height;
            }
            index += 1;
        }
    }
}

pub fn build_args(incoming: &[OsString], options: &LaunchOptions) -> Vec<OsString> {
    let has = |flag: &str| incoming.iter().any(|a| eq_ci(a, flag));
    let mut args = incoming.to_vec();
    if options.windowed && !has("-win") {
        args.push("-win".into());
    }
    if !has("-xres") {
        args.push("-xres".into());
        args.push(options.width.to_string().into());
    }
    if !has("-yres") {
        args.push("-yres".into());
        args.push(options.height.to_string().into());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::launch::testing::{opts, os};

    #[test]
    fn args_are_forwarded_and_completed() {
        assert_eq!(
            build_args(&[], &opts()),
            os(&["-xres", "1920", "-yres", "1080"])
        );
        let windowed = LaunchOptions {
            windowed: true,
            ..opts()
        };
        assert_eq!(
            build_args(&os(&["-quickstart"]), &windowed),
            os(&["-quickstart", "-win", "-xres", "1920", "-yres", "1080"])
        );
        // Flags already present are not duplicated, whatever their case.
        assert_eq!(
            build_args(&os(&["-WIN", "-XRES", "800", "-yres", "600"]), &windowed),
            os(&["-WIN", "-XRES", "800", "-yres", "600"])
        );
        assert_eq!(
            build_args(&os(&["-yres", "600"]), &opts()),
            os(&["-yres", "600", "-xres", "1920"])
        );
    }

    #[test]
    fn launch_options_follow_the_override_chain() {
        let mut launcher = LauncherSettingsFile::default();
        let ini = crate::settings::ini::IniDocument::parse("Resolution = 1600 900\n").values();
        let none = IniValues::default();
        let o = LaunchOptions::resolve(&launcher, &none, || (2560, 1440), &[]);
        assert_eq!((o.width, o.height, o.windowed), (2560, 1440, false));
        // launcher.json beats native, and Options.ini beats launcher.json.
        launcher.windowed = true;
        launcher.resolution_width = 1280;
        launcher.resolution_height = 720;
        let o = LaunchOptions::resolve(&launcher, &none, || unreachable!(), &[]);
        assert_eq!((o.width, o.height, o.windowed), (1280, 720, true));
        let o = LaunchOptions::resolve(&launcher, &ini, || unreachable!(), &[]);
        assert_eq!((o.width, o.height), (1600, 900));
        // Command-line args beat everything.
        let o = LaunchOptions::resolve(
            &launcher,
            &ini,
            || unreachable!(),
            &os(&["-xres", "640", "-YRES", "480"]),
        );
        assert_eq!((o.width, o.height), (640, 480));
        let o = LaunchOptions::resolve(
            &LauncherSettingsFile::default(),
            &none,
            || (1, 1),
            &os(&["-win", "-xres", "x"]),
        );
        assert!(o.windowed);
        assert_eq!(o.width, 1, "an unparsable value is ignored");
        let o = LaunchOptions::resolve(
            &LauncherSettingsFile::default(),
            &none,
            || (1, 1),
            &os(&["-xres"]),
        );
        assert_eq!(o.width, 1, "a trailing flag without a value is ignored");
    }
}
