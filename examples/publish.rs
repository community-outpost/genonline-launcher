//! Publishes the stage folder of one game into a local copy of the bucket, or makes a content key.
//!
//! ```text
//! cargo run --release --example publish -- --stage <stage folder> --game zerohour|generals \
//!     --release <id> --out <bucket copy> [--channel test|live] [--sequence N] [--key <secret key file>]
//!     [--replay-exe-crc <crc> --replay-build-time <time> [--replay-compatible-crcs <crc,...>]]
//!     [--store-plugin <name> ...] [--expires-in-days N] [--min-launcher X.Y.Z] [--allow-no-crash-dsn]
//! cargo run --release --example publish -- pack --kind data|plugin --name <pack> --stage <folder> \
//!     --game zerohour|generals --release <id> --out <bucket copy> --channel test|live
//!     [--client-release <id>] [--title <text>] [--summary <text>] [--sequence N] [--key <secret key file>]
//! cargo run --release --example publish -- pack --kind maps|addon --name <pack> --stage <folder> \
//!     --game zerohour|generals --release <id> --out <bucket copy>
//!     [--title <text>] [--summary <text>] [--required true|false] [--sequence N] [--key <secret key file>]
//! cargo run --release --example publish -- disable --game zerohour|generals --channel test|live \
//!     --out <bucket copy> [--sequence N] [--key <secret key file>]
//! cargo run --release --example publish -- replays --game zerohour|generals --out <bucket copy> \
//!     --retail <unmodified game folder> [--release <id> ...] [--remove <id> ...] [--key <secret key file>]
//! cargo run --release --example publish -- keygen --out <name>
//! cargo run --release --example publish -- retail-media --retail <retail game folder> --into <stage folder>
//! ```
//!
//! Without `--key` nothing is signed. The key password is read from `GENONLINE_KEY_PASSWORD`, or
//! asked on the terminal when that is not set. The key and the password are never printed. This
//! tool uploads nothing: copying `<bucket copy>\v1` to the bucket is a separate step.
//!
//! A release and `disable` go to the client of the system the tool runs on: its program names,
//! its execute marks and its platform folder of the feed, so each platform publishes on its own.

use genonline_launcher::{
    delivery::packs::PackKind,
    delivery::publish::{self, PackRequest, ReplaysRequest, Request},
    game::detect::Game,
    game::retail_media,
    settings::json::Channel,
};
use std::{env, error::Error, fs, path::PathBuf, process::ExitCode};

const PASSWORD_VARIABLE: &str = "GENONLINE_KEY_PASSWORD";

/// The crash report host that every client build with a DSN carries in its exe.
const CRASH_DSN_MARKER: &[u8] = b"errors.generals.online";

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
    let pair =
        minisign::KeyPair::generate_encrypted_keypair(minisign::KeyAlgorithm::Ed25519, password())?;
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
        retail_media::known_files()
            .iter()
            .map(|known| known.path)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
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
) -> Result<Option<genonline_launcher::content::replays::ReplayIdentity>, Box<dyn Error>> {
    use genonline_launcher::content::replays::{BuildTime, ReplayIdentity, parse_crc};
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

/// The options every publish shares: game, channel, sequence, stage, out, release and the key.
struct Common {
    game: Game,
    channel: Channel,
    sequence: Option<u64>,
    stage: PathBuf,
    out: PathBuf,
    release: String,
    secret: Option<minisign::SecretKey>,
}

impl Common {
    fn parse(args: &[String]) -> Result<Self, Box<dyn Error>> {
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
        let secret = option(args, "--key")
            .map(|path| -> Result<minisign::SecretKey, Box<dyn Error>> {
                Ok(
                    minisign::SecretKeyBox::from_string(&fs::read_to_string(path)?)?
                        .into_secret_key(password())?,
                )
            })
            .transpose()?;
        Ok(Self {
            game,
            channel,
            sequence,
            stage: PathBuf::from(required(args, "--stage")?),
            out: PathBuf::from(required(args, "--out")?),
            release: required(args, "--release")?,
            secret,
        })
    }

    fn sign(&self, data: &[u8]) -> Result<String, String> {
        let secret = self.secret.as_ref().ok_or("no key")?;
        minisign::sign(None, secret, data, Some("genonline release"), None)
            .map(|signature| signature.into_string())
            .map_err(|error| error.to_string())
    }

    fn signed(&self) -> &'static str {
        if self.secret.is_some() {
            "signed"
        } else {
            "NOT signed"
        }
    }
}

/// Every value of a repeated `--name value` option.
fn options(args: &[String], name: &str) -> Vec<String> {
    args.windows(2)
        .filter(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
        .collect()
}

/// `pack`: a store item of the Workbench. A data pack or an add-on is one archive, a map pack one
/// folder per map, and a plugin the files of `plugins/<name>/` for one client release.
fn run_pack(args: &[String]) -> Result<(), Box<dyn Error>> {
    let common = Common::parse(args)?;
    let kind = match required(args, "--kind")?.as_str() {
        "data" => PackKind::Data,
        "maps" => PackKind::Maps,
        "addon" => PackKind::Addon,
        "plugin" => PackKind::Plugin,
        other => return Err(format!("unknown pack kind {other}").into()),
    };
    let name = required(args, "--name")?;
    // Map packs and add-ons are the same on every channel, data packs and plugins belong to one.
    let channel = match (kind.per_channel(), option(args, "--channel")) {
        (false, None) => None,
        (false, Some(_)) => return Err("map packs and add-ons have no --channel".into()),
        (true, None) => return Err("data packs and plugins need --channel test|live".into()),
        (true, Some(_)) => Some(common.channel),
    };
    let (title, summary, client_release) = (
        option(args, "--title"),
        option(args, "--summary"),
        option(args, "--client-release"),
    );
    let required = match option(args, "--required").as_deref() {
        None => None,
        Some("true") => Some(true),
        Some("false") => Some(false),
        Some(other) => return Err(format!("--required takes true or false, not {other}").into()),
    };
    if required.is_some() && kind != PackKind::Maps {
        return Err("only map packs can be --required".into());
    }
    let sign = |data: &[u8]| common.sign(data);
    let published = publish::publish_pack(
        &PackRequest {
            game: common.game,
            channel,
            kind,
            name: &name,
            release: &common.release,
            stage: &common.stage,
            out: &common.out,
            sequence: common.sequence,
            title: title.as_deref(),
            summary: summary.as_deref(),
            client_release: client_release.as_deref(),
            required,
        },
        common.secret.is_some().then_some(&sign),
    )?;
    println!(
        "published pack {name} {} for {} on {}: sequence {}, {} files ({} bytes), {} new objects, {}",
        common.release,
        common.game.machine_name(),
        channel.map_or(
            "every channel",
            genonline_launcher::delivery::format::channel_name
        ),
        published.sequence,
        published.files,
        published.bytes,
        published.objects_written,
        common.signed()
    );
    println!("manifest sha256: {}", published.manifest_sha256);
    Ok(())
}

/// Refuses a client exe without the crash report DSN, unless `--allow-no-crash-dsn` is given.
fn check_crash_dsn(common: &Common, args: &[String]) -> Result<(), Box<dyn Error>> {
    if args.iter().any(|arg| arg == "--allow-no-crash-dsn") {
        return Ok(());
    }
    let exe = common.game.client_exe();
    let bytes = fs::read(common.stage.join(&exe))?;
    if !has_crash_dsn(&bytes) {
        return Err(format!(
            "{exe} has no crash report DSN; rebuild with GENONLINE_SENTRY_DSN set or a fresh build folder"
        )
        .into());
    }
    Ok(())
}

fn has_crash_dsn(bytes: &[u8]) -> bool {
    bytes
        .windows(CRASH_DSN_MARKER.len())
        .any(|window| window == CRASH_DSN_MARKER)
}

fn run(args: &[String]) -> Result<(), Box<dyn Error>> {
    let common = Common::parse(args)?;
    check_crash_dsn(&common, args)?;
    let (game, channel, release) = (common.game, common.channel, &common.release);
    let replay = replay_identity(args)?;
    let store_plugins = options(args, "--store-plugin");
    let expires = option(args, "--expires-in-days")
        .map(|days| days.parse::<u32>())
        .transpose()?
        .map(|days| chrono::Utc::now() + chrono::Days::new(days.into()));
    let min_launcher = option(args, "--min-launcher");
    let sign = |data: &[u8]| common.sign(data);
    let published = publish::publish(
        &Request {
            game,
            release,
            channel,
            stage: &common.stage,
            out: &common.out,
            sequence: common.sequence,
            replay,
            store_plugins: &store_plugins,
            expires,
            min_launcher: min_launcher.as_deref(),
        },
        common.secret.is_some().then_some(&sign),
    )?;
    println!(
        "published {release} for {} on {}: sequence {}, {} files ({} bytes), {} new objects, {}",
        game.machine_name(),
        genonline_launcher::delivery::format::channel_name(channel),
        published.sequence,
        published.files,
        published.bytes,
        published.objects_written,
        common.signed()
    );
    println!("manifest sha256: {}", published.manifest_sha256);
    for file in &published.excluded {
        println!("left out, retail file that the launcher copies from the player's game: {file}");
    }
    Ok(())
}

/// Turns a channel of a game off: its pointer says so, signed like a release pointer.
fn run_disable(args: &[String]) -> Result<(), Box<dyn Error>> {
    if option(args, "--channel").is_none() {
        return Err("disable needs --channel test|live".into());
    }
    // `disable` takes no stage folder and no release.
    let mut common_args = args.to_vec();
    common_args.extend(["--stage", "-", "--release", "-"].map(str::to_owned));
    let common = Common::parse(&common_args)?;
    let sign = |data: &[u8]| common.sign(data);
    let sequence = publish::disable(
        &common.out,
        common.game,
        common.channel,
        common.sequence,
        common.secret.is_some().then_some(&sign),
    )?;
    println!(
        "{} {} turned off: sequence {sequence}, {}",
        common.game.machine_name(),
        genonline_launcher::delivery::format::channel_name(common.channel),
        common.signed()
    );
    Ok(())
}

/// `replays`: the signed list that lets the launcher download what an old replay needs. It is made
/// from the releases and community patches in the bucket copy.
fn run_replays(args: &[String]) -> Result<(), Box<dyn Error>> {
    // `replays` takes no stage folder, and any number of releases.
    let mut common_args = args.to_vec();
    common_args.extend(["--stage", "-", "--release", "-"].map(str::to_owned));
    let common = Common::parse(&common_args)?;
    let retail = PathBuf::from(required(args, "--retail")?);
    let sign = |data: &[u8]| common.sign(data);
    let index = publish::publish_replays(
        &ReplaysRequest {
            game: common.game,
            out: &common.out,
            retail: &retail,
            releases: &options(args, "--release"),
            remove: &options(args, "--remove"),
        },
        common.secret.is_some().then_some(&sign),
    )?;
    for client in &index.clients {
        println!(
            "{}: exe CRC {:08X}, built {}",
            client.release, client.replay.exe_crc, client.replay.build_time
        );
        for data in &client.data {
            println!(
                "    INI CRC {:08X}: {}",
                data.ini_crc,
                data.patch.as_deref().unwrap_or("no community patch")
            );
        }
    }
    println!(
        "replay list of {}: {} clients, {} patches, {}",
        common.game.machine_name(),
        index.clients.len(),
        index.patches.len(),
        common.signed()
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = if args.first().is_some_and(|arg| arg == "keygen") {
        keygen(&args)
    } else if args.first().is_some_and(|arg| arg == "retail-media") {
        retail_media_files(&args)
    } else if args.first().is_some_and(|arg| arg == "pack") {
        run_pack(&args)
    } else if args.first().is_some_and(|arg| arg == "disable") {
        run_disable(&args)
    } else if args.first().is_some_and(|arg| arg == "replays") {
        run_replays(&args)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_crash_dsn_marker() {
        assert!(has_crash_dsn(b"MZ\0https://k@errors.generals.online/1\0"));
        assert!(!has_crash_dsn(b"MZ\0no dsn in this build\0"));
        assert!(!has_crash_dsn(b""));
    }

    #[test]
    fn opt_out_flag_skips_the_check() {
        let stage = env::temp_dir().join("publish_dsn_guard_test");
        fs::create_dir_all(&stage).unwrap();
        let common = Common {
            game: Game::ZeroHour,
            channel: Channel::Test,
            sequence: None,
            stage: stage.clone(),
            out: PathBuf::new(),
            release: String::new(),
            secret: None,
        };
        fs::write(stage.join(common.game.client_exe()), b"MZ").unwrap();
        let none = Vec::<String>::new();
        let error = check_crash_dsn(&common, &none).unwrap_err().to_string();
        assert!(error.contains("has no crash report DSN"));
        assert!(check_crash_dsn(&common, &["--allow-no-crash-dsn".into()]).is_ok());
        fs::remove_dir_all(&stage).unwrap();
    }
}
