//! Sandbox smoke test of the content updater with the real helper executable, without UAC.
//!
//! ```text
//! cargo build --manifest-path prototypes/rust-launcher/Cargo.toml
//! cargo run --manifest-path prototypes/rust-launcher/Cargo.toml --example update_smoke -- \
//!     <empty absolute sandbox dir> prototypes/rust-launcher/target/debug/GenOnlineLauncher.exe
//! ```
//!
//! Everything happens below the sandbox (a `--data-dir` layout plus a fake game folder): a local
//! mock CDN serves a manifest (with the live manifests' leading space in `sha256`), a server gate
//! and a generated package; the launcher-side code fetches, checks, downloads, verifies and
//! stages it. Run 1 starts the copied `helper\GenOnlineLauncher.exe --apply-update ... --data-dir
//! <sandbox>` as a plain child process (instead of `runas`): the real binary, including its
//! check that no game process runs on this machine. Runs 2 and 3 execute the same helper code
//! in-process with only the game-process check faked, so they complete even while the game runs:
//! a good package, then a broken one that is rolled back. The relaunch starts this example again
//! with `--data-dir`, which only records that it happened.

use generals_online_prototype::{
    config::UpdaterSettings,
    fsutil, inventory,
    paths::AppPaths,
    updater::{
        self, Cancel, Progress, Sources, UpdateClient,
        apply::{EacInstaller, SystemEacInstaller},
        helper::{self, Elevator, HelperSystem, SystemHelper},
        prepare, result,
    },
};
use std::{
    ffi::OsString,
    fs, io,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

const OLD_EXE: &[u8] = b"MZ old\x00111111\x00\x00Version:ProductTitle\x00";
const NEW_EXE: &[u8] = b"MZ new\x00240214\x00\x00Version:ProductTitle\x00";

/// Started by the helper's relaunch: note it and exit.
fn relaunched(args: &[OsString]) -> bool {
    if args.first().is_some_and(|a| a == "--data-dir") && args.len() == 2 {
        let _ = fs::write(Path::new(&args[1]).join("relaunched.txt"), "relaunched");
        return true;
    }
    false
}

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// A minimal HTTP/1.1 server for three routes.
/// Path and body of each route.
type Routes = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

fn serve(routes: Routes) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/cdn/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buffer = [0u8; 4096];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let head = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
            let body = routes
                .lock()
                .unwrap()
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, b)| b.clone());
            let response = match body {
                Some(body) => {
                    let mut out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    out.extend(body);
                    out
                }
                None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_vec(),
            };
            let _ = stream.write_all(&response);
        }
    });
    base
}

fn publish(routes: &Routes, package: &[u8]) {
    let manifest = format!(
        r#"{{"version":"240214","download_url":"https://cdn.playgenerals.online/GeneralsOnline_portable_240214.zip","size":{},"release_notes":null,"sha256":" {}"}}"#,
        package.len(),
        fsutil::sha256_hex_upper(package)
    );
    let gate = format!(r#"{{"execrc_60": {}}}"#, fsutil::crc32_bytes(NEW_EXE));
    *routes.lock().unwrap() = vec![
        ("/cdn/manifest.json".into(), manifest.into_bytes()),
        ("/cdn/VersionManifest".into(), gate.into_bytes()),
        (
            "/cdn/GeneralsOnline_portable_240214.zip".into(),
            package.to_vec(),
        ),
    ];
}

/// Runs the helper as a normal child process and waits for it (the sandbox game folder is
/// writable, so no elevation is needed).
struct ChildProcess {
    exit_code: Mutex<Option<i32>>,
}

impl Elevator for ChildProcess {
    fn launch(&self, program: &Path, args: &[OsString], working_dir: &Path) -> io::Result<()> {
        // The working directory is left alone: a sandbox below a long temporary path can exceed
        // what CreateProcess accepts for it (the real elevator uses the short helper folder).
        let _ = working_dir;
        let status = std::process::Command::new(program).args(args).status()?;
        *self.exit_code.lock().unwrap() = status.code();
        Ok(())
    }
}

/// Runs the helper code in this process; only the game-process check is faked.
struct InProcess {
    exit_code: Mutex<Option<i32>>,
    exe: Mutex<Option<PathBuf>>,
    system: SystemHelper,
    eac: SystemEacInstaller,
    runtime: generals_online_prototype::updater::runtime::SystemRuntimeRunner,
}

impl Elevator for InProcess {
    fn launch(&self, program: &Path, args: &[OsString], _working_dir: &Path) -> io::Result<()> {
        *self.exe.lock().unwrap() = Some(program.to_path_buf());
        let command = helper::parse(args).map_err(io::Error::other)?;
        *self.exit_code.lock().unwrap() = Some(helper::execute(command, self));
        Ok(())
    }
}

impl HelperSystem for InProcess {
    fn wait_for_exit(&self, pid: u32) {
        self.system.wait_for_exit(pid);
    }
    fn current_exe(&self) -> Option<PathBuf> {
        self.exe.lock().unwrap().clone()
    }
    fn game_running(&self) -> bool {
        false
    }
    fn eac(&self) -> &dyn EacInstaller {
        &self.eac
    }
    fn runtime_runner(&self) -> &dyn generals_online_prototype::updater::runtime::RuntimeRunner {
        // The smoke test never stages a runtime; the real runner would only run a verified one.
        &self.runtime
    }
    fn relaunch(&self, executable: &Path, data_dir: Option<&Path>) -> io::Result<()> {
        self.system.relaunch(executable, data_dir)
    }
    fn show_error(&self, message: &str) {
        println!("  (error dialog) {message}");
    }

    /// The smoke run is a sandbox: it never retires the real machine's old installs.
    fn retire_legacy_installs(&self) {
        println!("  (retire old installs skipped)");
    }
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            if path.is_dir() {
                out.push((format!("{name}\\"), Vec::new()));
                walk(root, &path, out);
            } else {
                out.push((name, fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// One prepare + helper run. Returns the helper's exit code.
async fn run_update(
    client: &UpdateClient,
    settings: &UpdaterSettings,
    paths: &AppPaths,
    game: &Path,
    launcher: &Path,
    sandbox: &Path,
    real_binary: bool,
) -> Result<Option<i32>, Box<dyn std::error::Error>> {
    let check = client.fetch_manifest().await?;
    let required = updater::update_required(game, settings, &check.manifest, check.approved_crc);
    println!(
        "  manifest {} from {} · sha256 {}… · gate CRC {:?} · update required: {required}",
        check.manifest.version,
        check.source,
        &check.manifest.sha256[..8],
        check.approved_crc
    );
    let updates = prepare::updates_root(paths.local_root());
    let last = Arc::new(Mutex::new(String::new()));
    let seen = last.clone();
    let prepared = prepare::prepare(
        client,
        &check,
        settings,
        &updates,
        launcher,
        &move |progress| {
            let label = match progress {
                Progress::Downloading { received, total } => {
                    format!("downloading {received}/{total}")
                }
                Progress::Verifying => "verifying".to_owned(),
                Progress::WaitingForPermission => "permission".to_owned(),
            };
            *seen.lock().unwrap() = label;
        },
        &Cancel::new(),
    )
    .await?;
    println!(
        "  staged {} (last progress: {})",
        prepared.staging.display(),
        last.lock().unwrap()
    );
    // A parent that has already exited, so the helper does not wait.
    let mut gone = std::process::Command::new("cmd")
        .args(["/C", "exit 0"])
        .spawn()?;
    let parent = gone.id();
    gone.wait()?;
    let child = ChildProcess {
        exit_code: Mutex::new(None),
    };
    let in_process = InProcess {
        exit_code: Mutex::new(None),
        exe: Mutex::new(None),
        system: SystemHelper::new(),
        eac: SystemEacInstaller,
        runtime: generals_online_prototype::updater::runtime::SystemRuntimeRunner,
    };
    let elevator: &dyn Elevator = if real_binary { &child } else { &in_process };
    prepare::start_helper(
        &prepared,
        game,
        paths.documents_data(),
        false,
        false,
        &std::env::current_exe()?,
        parent,
        Some(sandbox),
        elevator,
        &updates,
    )?;
    let code = if real_binary {
        *child.exit_code.lock().unwrap()
    } else {
        *in_process.exit_code.lock().unwrap()
    };
    Ok(code)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if relaunched(&args) {
        return Ok(());
    }
    let sandbox = PathBuf::from(
        args.first()
            .ok_or("pass an empty absolute sandbox folder")?,
    );
    let launcher = fs::canonicalize(args.get(1).ok_or("pass the built GenOnlineLauncher.exe")?)?;
    if !sandbox.is_absolute() || fs::read_dir(&sandbox).is_ok_and(|mut d| d.next().is_some()) {
        return Err("the sandbox must be an absolute, empty or missing folder".into());
    }
    let paths = AppPaths::with_data_dir(&sandbox);
    let settings = UpdaterSettings::load_validated()?;
    let game = sandbox.join("Games").join("Zero Hour");
    let docs = paths.documents_data().to_path_buf();
    write(&game.join("Generals.exe"), b"generals");
    write(&game.join("W3DZH.big"), b"big");
    write(&game.join("GeneralsOnlineZH_60.exe"), OLD_EXE);
    write(&game.join(".generalsonline-version"), b"111111");
    write(&game.join("dbghelp.dll"), b"delete rule");
    write(&game.join("old/gone.big"), b"owned by the old release");
    write(&game.join("user.txt"), b"user file");
    write(&docs.join("Maps/MyMap/my.map"), b"user map");
    write(
        &inventory::inventory_path(&game),
        inventory::to_json(vec![inventory::ManagedGameFile {
            root: "install".into(),
            path: "old/gone.big".into(),
        }])
        .as_bytes(),
    );

    let routes = Arc::new(Mutex::new(Vec::new()));
    let base = serve(routes.clone());
    let client = UpdateClient::new(Sources::single_base(&url::Url::parse(&base)?, &settings))?;

    println!("Run 1: the real helper binary (it refuses while a game process runs here)");
    let good = zip(&[
        ("GeneralsOnlineZH_60.exe", NEW_EXE),
        ("Data/INI/new.ini", b"ini"),
        ("GeneralsOnlineGameData/new.big", b"documents override"),
        ("Maps/NewMap/new.map", b"map"),
        ("EasyAntiCheat_EOS_Setup.exe", b"ignored"),
    ]);
    publish(&routes, &good);
    let updates = prepare::updates_root(paths.local_root());
    let before_real = (tree(&game), tree(&docs));
    let code = run_update(&client, &settings, &paths, &game, &launcher, &sandbox, true).await?;
    println!("  helper exit code: {code:?}");
    println!("  helper report: {:?}", result::take(&updates));
    let changed = before_real != (tree(&game), tree(&docs));
    println!("  game or Documents changed: {changed}");
    std::thread::sleep(Duration::from_millis(500));
    println!(
        "  launcher relaunched with --data-dir: {}",
        sandbox.join("relaunched.txt").is_file()
    );
    let _ = fs::remove_file(sandbox.join("relaunched.txt"));

    println!("Run 2: the same helper code in-process (game check faked), good package");
    let code = run_update(
        &client, &settings, &paths, &game, &launcher, &sandbox, false,
    )
    .await?;
    println!("  helper exit code: {code:?}");
    let report = result::take(&updates);
    println!("  helper report: {report:?}");
    for (label, path) in [
        ("new exe", game.join("GeneralsOnlineZH_60.exe")),
        ("new ini", game.join("Data/INI/new.ini")),
        (
            "override into Documents",
            docs.join("GeneralsOnlineGameData/new.big"),
        ),
        ("map into Documents", docs.join("Maps/NewMap/new.map")),
        ("user file kept", game.join("user.txt")),
        ("user map kept", docs.join("Maps/MyMap/my.map")),
    ] {
        println!("  {label}: {}", path.is_file());
    }
    for (label, path) in [
        ("delete rule (dbghelp.dll)", game.join("dbghelp.dll")),
        ("obsolete owned file", game.join("old/gone.big")),
        (
            "ignored EAC setup",
            game.join("EasyAntiCheat_EOS_Setup.exe"),
        ),
    ] {
        println!("  {label} removed/absent: {}", !path.exists());
    }
    println!(
        "  marker: {:?}",
        fs::read_to_string(game.join(".generalsonline-version"))?
    );
    println!(
        "  inventory:\n{}",
        fs::read_to_string(inventory::inventory_path(&game))?
    );
    let check = client.fetch_manifest().await?;
    println!(
        "  update required afterwards (gate + marker): {}",
        updater::update_required(&game, &settings, &check.manifest, check.approved_crc)
    );
    std::thread::sleep(Duration::from_millis(500));
    println!(
        "  launcher relaunched with --data-dir: {}",
        sandbox.join("relaunched.txt").is_file()
    );
    let _ = fs::remove_file(sandbox.join("relaunched.txt"));

    println!("Run 3: in-process, a package whose copy fails midway (a destination is a folder)");
    fs::create_dir_all(game.join("Data/INI/zzz.ini"))?;
    let before = (tree(&game), tree(&docs));
    let broken = zip(&[
        (
            "GeneralsOnlineZH_60.exe",
            b"MZ newer\x00240215\x00\x00Version:ProductTitle\x00",
        ),
        ("Data/INI/new.ini", b"changed"),
        ("Data/INI/zzz.ini", b"cannot replace a folder"),
    ]);
    publish(&routes, &broken);
    let code = run_update(
        &client, &settings, &paths, &game, &launcher, &sandbox, false,
    )
    .await?;
    println!("  helper exit code: {code:?}");
    println!("  helper report: {:?}", result::take(&updates));
    let after = (tree(&game), tree(&docs));
    println!(
        "  game and Documents byte-identical to before: {}",
        before == after
    );
    println!(
        "  journal or backups left: {}",
        after
            .0
            .iter()
            .chain(after.1.iter())
            .any(|(name, _)| name.contains(".generalsonline-update")
                || name.contains(".generalsonline-rollback"))
    );
    let logs = paths.logs_dir();
    let log_files = fs::read_dir(&logs).map(|d| d.count()).unwrap_or(0);
    println!("  helper log files in {}: {log_files}", logs.display());
    Ok(())
}
