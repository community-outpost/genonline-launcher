//! What the Easy Anti-Cheat bootstrapper says about a launch, from its log
//! `%APPDATA%\EasyAntiCheat\<ProductId>\<DeploymentId>\anticheatlauncher.log` (one per launch,
//! older runs renamed to `anticheatlauncher-backup-<date>.log`).
//!
//! The format is Epic's and not a documented contract: the home uses it only for the line under
//! the Starting button and to name a failure. Whether the game starts or runs never depends on it.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// The bootstrapper's result for a game that loaded with Easy Anti-Cheat.
pub const LOADED: u32 = 301;

/// The latest thing the log says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// The loader started and checks the anti-cheat module at Epic's servers.
    Checking,
    /// The module is current: the game starts and loads it.
    Loading,
    /// `Launcher finished with: <code>, '<text>'`.
    Finished { code: u32, text: String },
}

impl Progress {
    /// A result other than [`LOADED`]: the game did not start protected.
    pub fn failure(&self) -> Option<(u32, &str)> {
        match self {
            Self::Finished { code, text } if *code != LOADED => Some((*code, text)),
            _ => None,
        }
    }
}

/// The last step the log text reaches; `None` before any known line.
pub fn parse(text: &str) -> Option<Progress> {
    let mut progress = None;
    for line in text.lines() {
        if let Some(rest) = line
            .split_once("Launcher finished with: ")
            .map(|(_, rest)| rest)
        {
            let (code, text) = rest.split_once(", ").unwrap_or((rest, ""));
            if let Ok(code) = code.trim().parse() {
                let text = text.trim_end();
                let text = text.strip_suffix('.').unwrap_or(text);
                progress = Some(Progress::Finished {
                    code,
                    text: text.trim_matches('\'').to_owned(),
                });
            }
        } else if line.contains("Connect result:") {
            progress = Some(Progress::Loading);
        } else if line.contains("Loader initializing") || line.contains("[Connection]") {
            progress = Some(Progress::Checking);
        }
    }
    progress
}

/// `%APPDATA%\EasyAntiCheat`, where every product keeps its logs.
pub fn root() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|path| PathBuf::from(path).join("EasyAntiCheat"))
}

/// The log of the launch started at `since`: the newest `anticheatlauncher.log` of any product
/// written since then. `None` when there is none or it cannot be read.
pub fn read_since(root: &Path, since: SystemTime) -> Option<Progress> {
    // File times are coarse; a log opened in the same second as the click still counts.
    let since = since.checked_sub(Duration::from_secs(2)).unwrap_or(since);
    let newest = fs::read_dir(root)
        .ok()?
        .flatten()
        .filter_map(|product| fs::read_dir(product.path()).ok())
        .flat_map(|deployments| deployments.flatten())
        .map(|deployment| deployment.path().join("anticheatlauncher.log"))
        .filter_map(|log| Some((fs::metadata(&log).ok()?.modified().ok()?, log)))
        .filter(|(modified, _)| *modified >= since)
        .max_by_key(|(modified, _)| *modified)?;
    parse(&String::from_utf8_lossy(&fs::read(newest.1).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "[23:42:59:915] [Windows] [EAC Bootstrapper] [Info] ";

    fn log(lines: &[&str]) -> String {
        lines.iter().map(|line| format!("{LINE}{line}\n")).collect()
    }

    #[test]
    fn the_log_reads_as_checking_loading_and_the_result() {
        let opened = log(&[
            "Log file open, 2026-11-26 23:42:59Z.",
            "System name: 'win64_wow64'.",
        ]);
        assert_eq!(parse(&opened), None);
        let mut text = opened
            + &log(&["Loader initializing with bootstrapper version 1.9.3, architecture: x86-64."]);
        assert_eq!(parse(&text), Some(Progress::Checking));
        text += &log(&[
            "Loader component initialized.",
            "[Connection] Connecting to URL: https://modules-cdn.eac-prod.on.epicgames.com/modules/x/y/win64_wow64",
        ]);
        assert_eq!(parse(&text), Some(Progress::Checking));
        text += &log(&[
            "[Connection] Connect result: No error (0) Response Code: 304 Destination IP: 3.173.161.128",
            "No update needed.",
        ]);
        assert_eq!(parse(&text), Some(Progress::Loading));
        let loaded = text.clone()
            + &log(&[
                "Launcher finished with: 301, 'Easy Anti-Cheat successfully loaded in-game'.",
                "Successfully initialized the Easy Anti-Cheat module, waiting for game window to become visible.",
                "Terminating with: 0.",
            ]);
        let progress = parse(&loaded).unwrap();
        assert_eq!(
            progress,
            Progress::Finished {
                code: 301,
                text: "Easy Anti-Cheat successfully loaded in-game".into()
            }
        );
        assert_eq!(progress.failure(), None);
        // Seen on the owner's machine with a client whose product was not registered.
        let failed = text
            + &log(&["Launcher finished with: 210, 'Unrecognized game client. Cannot continue.'."]);
        assert_eq!(
            parse(&failed).unwrap().failure(),
            Some((210, "Unrecognized game client. Cannot continue."))
        );
        // Garbage is no step.
        assert_eq!(parse("Launcher finished with: abc"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn the_log_of_this_launch_is_the_newest_written_since_the_click() {
        let root = tempfile::tempdir().unwrap();
        let since = SystemTime::now();
        assert_eq!(read_since(root.path(), since), None);
        let product = root.path().join("product").join("deployment");
        fs::create_dir_all(&product).unwrap();
        fs::write(
            product.join("anticheatlauncher-backup-2026.09.27-05.20.42.log"),
            log(&["Loader initializing"]),
        )
        .unwrap();
        assert_eq!(read_since(root.path(), since), None);
        fs::write(
            product.join("anticheatlauncher.log"),
            log(&["Loader initializing"]),
        )
        .unwrap();
        assert_eq!(read_since(root.path(), since), Some(Progress::Checking));
        // A log from before the click belongs to another launch.
        let later = SystemTime::now() + Duration::from_secs(60);
        assert_eq!(read_since(root.path(), later), None);
        assert_eq!(read_since(&root.path().join("missing"), since), None);
    }
}
