//! A second start's options for the launcher that already runs.
//!
//! A start that finds another launcher on its data root (`single_instance`) only gets that
//! launcher to show its window. When it was given options (`--play`, `--game`, `--channel` or game
//! arguments) it also leaves them in `<data root>\launcher-request.json`
//! ([`AppPaths::start_request`]), and the running launcher takes them on its 1 s timer and applies
//! them as if it had been started with them. A request older than [`MAX_AGE`] is dropped, so a
//! launcher that was busy elsewhere (setup) never starts the game long after the click.

use super::cli::Cli;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs, io,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How long a request waits for the running launcher.
pub(crate) const MAX_AGE: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
struct Request {
    /// Seconds since the Unix epoch.
    written: u64,
    args: Vec<String>,
}

/// A start with options the running launcher should apply.
pub(crate) fn forwards(cli: &Cli) -> bool {
    cli.play || cli.game.is_some() || cli.channel.is_some() || !cli.game_args.is_empty()
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Leaves this start's arguments for the running launcher, replacing an earlier request.
pub(crate) fn write(path: &Path, args: &[OsString], now: SystemTime) -> io::Result<()> {
    let request = Request {
        written: seconds(now),
        args: args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect(),
    };
    let json = serde_json::to_vec(&request).map_err(io::Error::other)?;
    genonline_launcher::platform::fsutil::atomic_write(path, &json)
}

/// Takes the waiting request: it is removed in any case, and an old or unreadable one gives `None`.
pub(crate) fn take(path: &Path, now: SystemTime) -> Option<Vec<OsString>> {
    let bytes = fs::read(path).ok()?;
    let _ = fs::remove_file(path);
    let request: Request = serde_json::from_slice(&bytes).ok()?;
    let age = seconds(now).saturating_sub(request.written);
    (age <= MAX_AGE.as_secs()).then(|| request.args.into_iter().map(OsString::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::cli::parse_cli;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn only_a_start_with_options_forwards() {
        let forwards_of = |list: &[&str]| forwards(&parse_cli(args(list)).unwrap());
        assert!(!forwards_of(&[]));
        assert!(!forwards_of(&["--data-dir", r"C:\scratch"]));
        assert!(forwards_of(&["--play"]));
        assert!(forwards_of(&["--game", "generals"]));
        assert!(forwards_of(&["--channel", "test"]));
        assert!(forwards_of(&["-win"]));
    }

    #[test]
    fn a_request_is_taken_once_with_its_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-request.json");
        let now = SystemTime::now();
        let sent = args(&["--play", "--game", "generals", "-win"]);
        write(&path, &sent, now).unwrap();
        assert_eq!(take(&path, now + Duration::from_secs(2)), Some(sent));
        assert_eq!(take(&path, now), None);
        assert!(!path.exists());
    }

    #[test]
    fn a_later_request_replaces_an_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-request.json");
        let now = SystemTime::now();
        write(&path, &args(&["--game", "generals"]), now).unwrap();
        write(&path, &args(&["--play"]), now).unwrap();
        assert_eq!(take(&path, now), Some(args(&["--play"])));
    }

    #[test]
    fn an_old_or_unreadable_request_is_dropped_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-request.json");
        let then = SystemTime::now();
        write(&path, &args(&["--play"]), then).unwrap();
        assert_eq!(take(&path, then + MAX_AGE + Duration::from_secs(1)), None);
        assert!(!path.exists());
        fs::write(&path, b"not json").unwrap();
        assert_eq!(take(&path, then), None);
        assert!(!path.exists());
    }
}
