//! Publishes the stage folder of one game into a local copy of the bucket, or makes a content key.
//!
//! ```text
//! cargo run --release --example publish -- --stage <stage folder> --game zerohour|generals \
//!     --release <id> --out <bucket copy> [--channel test|live] [--sequence N] [--key <secret key file>] //!     [--replay-exe-crc <crc> --replay-build-time <time> [--replay-compatible-crcs <crc,...>]]
//! cargo run --release --example publish -- keygen --out <name>
//! cargo run --release --example publish -- retail-media --retail <retail game folder> --into <stage folder>
//! ```
//!
//! Without `--key` nothing is signed. The key password is read from `GENONLINE_KEY_PASSWORD`, or
//! asked on the terminal when that is not set. The key and the password are never printed. This
//! tool uploads nothing: copying `<bucket copy>\v1` to the bucket is a separate step.

use generals_online_prototype::{
    detect::Game,
    publish::{self, Request},
    retail_media,
    settings::json::Channel,
};
use std::{env, error::Error, fs, path::PathBuf, process::ExitCode};

const PASSWORD_VARIABLE: &str = "GENONLINE_KEY_PASSWORD";

fn password() -> Option<String> {
    env::var(PASSWORD_VARIABLE)
        .ok()
        .filter(|value| !value.is_empty())
}

/// The value after `--name`.
fn option(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

fn required(args: &[String], name: &str) -> Result<String, String> {
    option(args, name).ok_or_else(|| format!("missing {name}"))
}

/// `<name>.key` (encrypted) and `<name>.pub`. Prints the public key as `delivery.content_keys`
/// takes it.
fn keygen(args: &[String]) -> Result<(), Box<dyn Error>> {
    use base64::Engine;
    let name = required(args, "--out")?;
    let pair = minisign::KeyPair::generate_encrypted_keypair(password())?;
    let public = pair.pk.to_box()?.into_string();
    fs::write(format!("{name}.key"), pair.sk.to_box(None)?.into_string())?;
    fs::write(format!("{name}.pub"), &public)?;
    println!(
        "content key: {}",
        base64::engine::general_purpose::STANDARD.encode(public)
    );
    println!("secret key: {name}.key (keep it offline, back it up, never share it)");
    Ok(())
}

/// Writes the canonical retail media files of a retail game folder into a stage folder. The
/// Easy Anti-Cheat catalog then covers them, and the publisher leaves them out of the release.
fn retail_media_files(args: &[String]) -> Result<(), Box<dyn Error>> {
    let (retail, into) = (
        PathBuf::from(required(args, "--retail")?),
        PathBuf::from(required(args, "--into")?),
    );
    let written = retail_media::sync(Game::ZeroHour, &retail, &into)?;
    println!(
        "retail media: {written} written of {} files, into {}",
        retail_media::known_files().len(),
        into.display()
    );
    Ok(())
}

/// The replay identity of `--replay-exe-crc <crc> --replay-build-time <time>
/// [--replay-compatible-crcs <crc,crc,...>]`, the values the built client reports: the exe CRC it
/// writes into replays, its build time ("2026-11-23T18:57:51" or "Nov 23 2026 18:57:51") and the
/// other exe CRCs it plays. None of them: no identity.
fn replay_identity(
    args: &[String],
) -> Result<Option<generals_online_prototype::replays::ReplayIdentity>, Box<dyn Error>> {
    use generals_online_prototype::replays::{BuildTime, ReplayIdentity, parse_crc};
    let crc = |text: &str| parse_crc(text).ok_or_else(|| format!("not a CRC: {text}"));
    let (written, built, compatible) = (
        option(args, "--replay-exe-crc"),
        option(args, "--replay-build-time"),
        option(args, "--replay-compatible-crcs"),
    );
    let (Some(written), Some(built)) = (written.as_deref(), built.as_deref()) else {
        if written.is_some() || built.is_some() || compatible.is_some() {
            return Err("--replay-exe-crc and --replay-build-time go together".into());
        }
        return Ok(None);
    };
    Ok(Some(ReplayIdentity {
        exe_crc: crc(written)?,
        compatible_exe_crcs: compatible
            .as_deref()
            .unwrap_or("")
            .split([',', ';'])
            .filter(|part| !part.trim().is_empty())
            .map(crc)
            .collect::<Result<_, _>>()?,
        build_time: BuildTime::parse_iso(built)
            .or_else(|| BuildTime::find(built))
            .ok_or_else(|| format!("not a build time: {built}"))?,
    }))
}

fn run(args: &[String]) -> Result<(), Box<dyn Error>> {
    let game = match required(args, "--game")?.as_str() {
        "zerohour" => Game::ZeroHour,
        "generals" => Game::Generals,
        other => return Err(format!("unknown game {other}").into()),
    };
    let channel = match option(args, "--channel").as_deref() {
        None | Some("test") => Channel::Test,
        Some("live") => Channel::Live,
        Some(other) => return Err(format!("unknown channel {other}").into()),
    };
    let sequence = option(args, "--sequence")
        .map(|value| value.parse::<u64>())
        .transpose()?;
    let (stage, out) = (
        PathBuf::from(required(args, "--stage")?),
        PathBuf::from(required(args, "--out")?),
    );
    let release = required(args, "--release")?;
    let replay = replay_identity(args)?;
    let secret = option(args, "--key")
        .map(|path| -> Result<minisign::SecretKey, Box<dyn Error>> {
            Ok(
                minisign::SecretKeyBox::from_string(&fs::read_to_string(path)?)?
                    .into_secret_key(password())?,
            )
        })
        .transpose()?;
    let sign = |data: &[u8]| -> Result<String, String> {
        let secret = secret.as_ref().ok_or("no key")?;
        minisign::sign(None, secret, data, Some("genonline release"), None)
            .map(|signature| signature.into_string())
            .map_err(|error| error.to_string())
    };
    let published = publish::publish(
        &Request {
            game,
            release: &release,
            channel,
            stage: &stage,
            out: &out,
            sequence,
            replay,
        },
        secret.is_some().then_some(&sign),
    )?;
    println!(
        "published {release} for {} on {}: sequence {}, {} files ({} bytes), {} new objects, {}",
        game.machine_name(),
        generals_online_prototype::delivery::channel_name(channel),
        published.sequence,
        published.files,
        published.bytes,
        published.objects_written,
        if secret.is_some() {
            "signed"
        } else {
            "NOT signed"
        }
    );
    println!("manifest sha256: {}", published.manifest_sha256);
    for file in &published.excluded {
        println!("left out, retail file that the launcher copies from the player's game: {file}");
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = if args.first().is_some_and(|arg| arg == "keygen") {
        keygen(&args)
    } else if args.first().is_some_and(|arg| arg == "retail-media") {
        retail_media_files(&args)
    } else {
        run(&args)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
