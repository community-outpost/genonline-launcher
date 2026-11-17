//! The v2 publisher commands (PATCH_FORMAT 10): argument parsing only. The work is
//! `updater::v2::publish`; compression and signing are `tools.rs` (zstd and minisign, which the
//! launcher never links).

use crate::tools::{self, SigningKey};
use chrono::Utc;
use generals_online_prototype::{
    fsutil,
    updater::v2::{
        TrustedKeys, V2Game,
        publish::{self, ClientRequest, PackRequest, PromoteRequest, Signer},
    },
};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

pub const USAGE: &str = "\
usage: patch_pack keygen --out <dir> --name release|channel [--password-env <VAR>]
       patch_pack client <client folder> --publish <dir> --game zerohour|generals --id <id>
                  --game-exe-crc <hex> [--data-formats 6,7] [--min-launcher <ver>]
                  [--created <RFC 3339>] --release-key <file> [--password-env <VAR>]
       patch_pack pack <pack folder> --publish <dir> --game zerohour|generals --name <name>
                  --id <id> --data-format <n> [--exclude <path>]... [--variants <file>]
                  [--options <file>] [--created <RFC 3339>] [--sign <key file>]
                  [--password-env <VAR>]
       patch_pack promote --publish <dir> --channel live|stage|dev --game zerohour|generals
                  --client <id> [--pack <name>=<id>]... [--optional <name>]...
                  [--legacy-identity <id>] [--created <RFC 3339>] [--expires 90d|<RFC 3339>]
                  --release-pub <file> --channel-key <file> [--password-env <VAR>]
       patch_pack verify --publish <dir> --release-pub <file> --channel-pub <file>
`created` comes from --created or SOURCE_DATE_EPOCH, never the clock (promote needs one).";

/// A failure: 2 for bad arguments (with the usage), 1 for the rest.
enum Failure {
    Usage(String),
    Failed(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// The flags of one command: `(name, repeatable)`, and how many positional arguments it takes.
struct Flags {
    positional: Vec<String>,
    values: BTreeMap<&'static str, Vec<String>>,
}

impl Flags {
    fn parse(
        args: &[String],
        allowed: &[(&'static str, bool)],
        positionals: usize,
    ) -> Result<Self, Failure> {
        let mut flags = Self {
            positional: Vec::new(),
            values: BTreeMap::new(),
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if !arg.starts_with("--") {
                if flags.positional.len() == positionals {
                    return Err(Failure::Usage(format!("unexpected argument {arg}")));
                }
                flags.positional.push(arg.clone());
                continue;
            }
            let Some(&(name, repeatable)) = allowed.iter().find(|(name, _)| *name == arg) else {
                return Err(Failure::Usage(format!("unknown option {arg}")));
            };
            let value = args
                .next()
                .ok_or_else(|| Failure::Usage(format!("{arg} needs a value")))?;
            let values = flags.values.entry(name).or_default();
            if !repeatable && !values.is_empty() {
                return Err(Failure::Usage(format!("{arg} is given twice")));
            }
            values.push(value.clone());
        }
        if flags.positional.len() < positionals {
            return Err(Failure::Usage("missing the input folder".into()));
        }
        Ok(flags)
    }

    fn one(&self, name: &str) -> Option<&str> {
        self.values
            .get(name)
            .and_then(|values| values.first())
            .map(String::as_str)
    }

    fn required(&self, name: &str) -> Result<&str, Failure> {
        self.one(name)
            .ok_or_else(|| Failure::Usage(format!("missing {name}")))
    }

    fn all(&self, name: &str) -> &[String] {
        self.values.get(name).map_or(&[], Vec::as_slice)
    }

    fn path(&self, name: &str) -> Result<PathBuf, Failure> {
        self.required(name).map(PathBuf::from)
    }

    fn game(&self) -> Result<V2Game, Failure> {
        let text = self.required("--game")?;
        V2Game::parse(text)
            .ok_or_else(|| Failure::Usage(format!("--game {text:?} must be zerohour or generals")))
    }

    fn number(&self, name: &str, text: &str) -> Result<u64, Failure> {
        text.trim()
            .parse()
            .map_err(|_| Failure::Usage(format!("{name} {text:?} is not a number")))
    }

    fn created(&self) -> Result<Option<chrono::DateTime<Utc>>, Failure> {
        let epoch = env::var("SOURCE_DATE_EPOCH").ok();
        Ok(publish::created_time(
            self.one("--created"),
            epoch.as_deref(),
        )?)
    }
}

impl Signer for SigningKey {
    fn public_key(&self) -> String {
        self.public_line()
    }

    fn sign(&self, data: &[u8], file: &str) -> Result<Vec<u8>, String> {
        SigningKey::sign(self, data, file)
    }
}

/// The key password: the variable `--password-env` names, else asked without echo.
fn password(flags: &Flags, prompt: &str) -> Result<String, String> {
    match flags.one("--password-env") {
        Some(name) => env::var(name).map_err(|_| format!("the variable {name} is not set")),
        None => rpassword::prompt_password(prompt).map_err(|e| format!("password prompt: {e}")),
    }
}

fn load_key(flags: &Flags, path: &Path) -> Result<SigningKey, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let password = password(flags, &format!("Password for {}: ", path.display()))?;
    SigningKey::load(&text, password).map_err(|e| format!("{}: {e}", path.display()))
}

fn public_keys(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

const PASSWORD: (&str, bool) = ("--password-env", false);

fn keygen(args: &[String]) -> Result<(), Failure> {
    let flags = Flags::parse(args, &[("--out", false), ("--name", false), PASSWORD], 0)?;
    let out = flags.path("--out")?;
    let name = flags.required("--name")?;
    if !["release", "channel"].contains(&name) {
        return Err(Failure::Usage("--name must be release or channel".into()));
    }
    let installer = Path::new(env!("CARGO_MANIFEST_DIR")).join("installer");
    let absolute = std::path::absolute(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    if fsutil::is_within_or_equal(&installer, &absolute) {
        return Err(Failure::Failed(format!(
            "{} is in installer/; keep the secret key outside the repository",
            out.display()
        )));
    }
    let password = match flags.one("--password-env") {
        Some(_) => password(&flags, "")?,
        None => {
            println!("A password to encrypt the {name} secret key:");
            let first = password(&flags, "Password: ")?;
            let second = password(&flags, "Password (again): ")?;
            if first != second {
                return Err(Failure::Failed("the passwords differ".into()));
            }
            first
        }
    };
    let generated = tools::keygen(&out, name, password)?;
    println!("key id:     {}", generated.key_id);
    println!(
        "secret key: {} (encrypted; keep it offline, never on the CDN)",
        out.join(format!("{name}.key")).display()
    );
    println!("public key: {}", out.join(format!("{name}.pub")).display());
    println!("Add this line to installer/content-{name}.key.pub:");
    println!("{}", generated.public_line);
    Ok(())
}

fn client(args: &[String]) -> Result<(), Failure> {
    let flags = Flags::parse(
        args,
        &[
            ("--publish", false),
            ("--game", false),
            ("--id", false),
            ("--game-exe-crc", false),
            ("--data-formats", false),
            ("--min-launcher", false),
            ("--created", false),
            ("--release-key", false),
            PASSWORD,
        ],
        1,
    )?;
    let data_formats = match flags.one("--data-formats") {
        None => Vec::new(),
        Some(list) => list
            .split(',')
            .map(|part| flags.number("--data-formats", part))
            .collect::<Result<_, _>>()?,
    };
    let request = ClientRequest {
        input: PathBuf::from(&flags.positional[0]),
        game: flags.game()?,
        id: flags.required("--id")?.to_owned(),
        game_exe_crc: flags.required("--game-exe-crc")?.to_owned(),
        data_formats,
        min_launcher: flags.one("--min-launcher").map(str::to_owned),
        created: flags.created()?,
    };
    let publish = flags.path("--publish")?;
    let key = load_key(&flags, &flags.path("--release-key")?)?;
    let published = publish::publish_client(&publish, &request, tools::compress, &key)?;
    println!("{}", published.summary());
    Ok(())
}

fn pack(args: &[String]) -> Result<(), Failure> {
    let flags = Flags::parse(
        args,
        &[
            ("--publish", false),
            ("--game", false),
            ("--name", false),
            ("--id", false),
            ("--data-format", false),
            ("--exclude", true),
            ("--variants", false),
            ("--options", false),
            ("--created", false),
            ("--sign", false),
            PASSWORD,
        ],
        1,
    )?;
    let sets = |name: &str| -> Result<Vec<publish::SetSpec>, Failure> {
        match flags.one(name) {
            None => Ok(Vec::new()),
            Some(path) => Ok(publish::read_sets(Path::new(path))?),
        }
    };
    let request = PackRequest {
        input: PathBuf::from(&flags.positional[0]),
        game: flags.game()?,
        name: flags.required("--name")?.to_owned(),
        id: flags.required("--id")?.to_owned(),
        data_format: flags.number("--data-format", flags.required("--data-format")?)?,
        exclude: flags.all("--exclude").to_vec(),
        variants: sets("--variants")?,
        options: sets("--options")?,
        created: flags.created()?,
    };
    let publish = flags.path("--publish")?;
    let key = match flags.one("--sign") {
        Some(path) => Some(load_key(&flags, Path::new(path))?),
        None => None,
    };
    let signer = key.as_ref().map(|key| key as &dyn Signer);
    let published = publish::publish_pack(&publish, &request, tools::compress, signer)?;
    println!("{}", published.summary());
    Ok(())
}

fn promote(args: &[String]) -> Result<(), Failure> {
    let flags = Flags::parse(
        args,
        &[
            ("--publish", false),
            ("--channel", false),
            ("--game", false),
            ("--client", false),
            ("--pack", true),
            ("--optional", true),
            ("--legacy-identity", false),
            ("--created", false),
            ("--expires", false),
            ("--release-pub", false),
            ("--channel-key", false),
            PASSWORD,
        ],
        0,
    )?;
    let packs = flags
        .all("--pack")
        .iter()
        .map(|pack| {
            pack.split_once('=')
                .map(|(name, id)| (name.to_owned(), id.to_owned()))
                .ok_or_else(|| Failure::Usage(format!("--pack {pack:?} is not <name>=<id>")))
        })
        .collect::<Result<_, _>>()?;
    let created = flags.created()?.ok_or_else(|| {
        Failure::Usage("promote needs --created <RFC 3339> or SOURCE_DATE_EPOCH".into())
    })?;
    let request = PromoteRequest {
        channel: flags.required("--channel")?.to_owned(),
        game: flags.game()?,
        client: flags.required("--client")?.to_owned(),
        packs,
        optional: flags.all("--optional").to_vec(),
        legacy_identity: flags.one("--legacy-identity").map(str::to_owned),
        created,
        expires: publish::expires_time(flags.one("--expires"), created)?,
        now: chrono::Utc::now(),
    };
    let publish = flags.path("--publish")?;
    let release_keys = TrustedKeys::from_lists(&public_keys(&flags.path("--release-pub")?)?, "")?;
    let key = load_key(&flags, &flags.path("--channel-key")?)?;
    let promoted = publish::promote(&publish, &request, &release_keys, &key)?;
    for line in &promoted.diff {
        println!("{line}");
    }
    println!("pointer:  {}", promoted.pointer.display());
    println!("sequence: {}", promoted.sequence);
    Ok(())
}

fn verify(args: &[String]) -> Result<(), Failure> {
    let flags = Flags::parse(
        args,
        &[
            ("--publish", false),
            ("--release-pub", false),
            ("--channel-pub", false),
        ],
        0,
    )?;
    let keys = TrustedKeys::from_lists(
        &public_keys(&flags.path("--release-pub")?)?,
        &public_keys(&flags.path("--channel-pub")?)?,
    )?;
    let findings = publish::verify(&flags.path("--publish")?, &keys, Utc::now());
    let mut problems = 0;
    for finding in &findings {
        match &finding.problem {
            None => println!("ok       {}", finding.item),
            Some(problem) => {
                problems += 1;
                println!("PROBLEM  {}: {problem}", finding.item);
            }
        }
    }
    if problems > 0 {
        return Err(Failure::Failed(format!("{problems} problem(s)")));
    }
    println!("verify passed: {} items", findings.len());
    Ok(())
}

/// Runs a v2 command (`args[0]` is one of `publish::COMMANDS`).
pub fn run(args: &[String]) -> ExitCode {
    let rest = &args[1..];
    let result = match args[0].as_str() {
        "keygen" => keygen(rest),
        "client" => client(rest),
        "pack" => pack(rest),
        "promote" => promote(rest),
        _ => verify(rest),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(message)) => {
            eprintln!("error: {message}\n{USAGE}");
            ExitCode::from(2)
        }
        Err(Failure::Failed(message)) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}
