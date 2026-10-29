//! Sandbox check of the launcher self-update without the UI: check the release manifest, download
//! and verify Setup, then start it passively with a relaunch (the process exits, Setup replaces
//! the installed launcher and starts it again with the same `--data-dir`).
//!
//! ```text
//! GO_LAUNCHER_SELF_UPDATE_URL=http://127.0.0.1:8000/launcher/installer-release.json ^
//!   cargo run --release --example selfupdate_roundtrip -- <absolute scratch data dir>
//! ```
//!
//! Setup installs into the folder registered by the previous Setup run (a temporary install made
//! with `/S /D=<dir>`), so run this only after such a test install. See `installer/README.md`.

use generals_online_prototype::{
    config::LauncherUpdates,
    selfupdate::{self, SelfUpdateClient, SelfUpdateConfig},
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
    let source = std::env::var("GO_LAUNCHER_SELF_UPDATE_URL")?;
    let settings = LauncherUpdates {
        enabled: true,
        source_url: "https://invalid.example/".into(),
    };
    let config = SelfUpdateConfig::new(&settings, Some(&source)).ok_or("invalid source URL")?;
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
    println!("signature verified ({} bytes); starting Setup", bytes.len());
    client.install(&release, bytes, Some(&data_dir))?;
    Err("Setup did not start".into())
}
