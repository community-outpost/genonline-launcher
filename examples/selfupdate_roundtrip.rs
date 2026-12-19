//! Sandbox check of the launcher self-update without the UI: check the release manifest, download
//! and verify the signed launcher exe, and stage it below the sandbox's data root. Nothing is
//! started: to finish the update by hand, run the printed command (it replaces the sandbox's
//! `genonline_launcher.exe` and starts it with the same `--data-dir`).
//!
//! ```text
//! GENONLINE_LAUNCHER_SELF_UPDATE_URL=http://127.0.0.1:8000/launcher/installer-release.json ^
//!   cargo run --release --example selfupdate_roundtrip -- <absolute scratch data dir>
//! ```
//!
//! See `installer/README.md` "Sandbox testing".

use genonline_launcher::{
    game::paths::AppPaths,
    platform::profile::{self, Profile},
    settings::config::LauncherUpdates,
    updater::selfupdate::{self, SelfUpdateClient, SelfUpdateConfig},
};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("usage: selfupdate_roundtrip <absolute scratch data dir>")?,
    );
    if !data_dir.is_absolute() {
        return Err("the data dir must be absolute".into());
    }
    let source = std::env::var("GENONLINE_LAUNCHER_SELF_UPDATE_URL")?;
    let settings = LauncherUpdates {
        enabled: true,
        source_url: "https://invalid.example/".into(),
    };
    let platform = profile::Active::LAUNCHER_RELEASE
        .ok_or("the launcher releases carry no launcher for this system")?;
    let config =
        SelfUpdateConfig::new(&settings, Some(&source), platform).ok_or("invalid source URL")?;
    let client = SelfUpdateClient::new(config);
    let running = selfupdate::running_version();
    let release = client.check(running)?.ok_or("no newer release")?;
    println!("running {running}, offered {}", release.version);
    let bytes = client.download(
        &release,
        running,
        &|received, total| {
            if total > 0 && received == total {
                println!("downloaded {received} bytes");
            }
        },
        || println!("download finished, verifying the signature"),
    )?;
    println!("signature and version verified ({} bytes)", bytes.len());
    let paths = AppPaths::with_data_dir(&data_dir);
    let staged = selfupdate::stage(&paths, release.version, &bytes)?;
    let args: Vec<String> = selfupdate::replace_args(std::process::id(), Some(&data_dir))
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    println!("staged {}", staged.display());
    println!(
        "to replace the sandbox launcher: \"{}\" {}",
        staged.display(),
        args.join(" ")
    );
    Ok(())
}
