//! Runs extraction, planning and apply against a real downloaded update package, inside a sandbox.
//!
//! ```text
//! cargo run --example real_package -- \
//!     <package.zip> <manifest.json> <empty short absolute sandbox dir> [server execrc_60]
//! ```
//!
//! Nothing outside the sandbox is touched: the game folder and documents folder are fakes below
//! it, the Easy Anti-Cheat setup is never run, and no game process check is made. A second apply
//! into a fresh fake game folder is forced to fail mid-way (a directory squats on one destination)
//! to prove the rollback restores the exact previous tree.

use generals_online_prototype::{
    config::UpdaterSettings,
    updater::{
        Cancel, UpdateManifest,
        apply::{self, ApplyEnv, ApplyRequest, EacInstaller, Mode},
        check, extract, plan,
    },
    version,
};
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Records the Easy Anti-Cheat setup call instead of running it.
struct FakeEac(Mutex<Vec<String>>);

impl EacInstaller for FakeEac {
    /// The setup never runs here, so its signature is not checked either.
    fn verify(&self, _setup: &std::fs::File, _path: &Path) -> Result<(), String> {
        Ok(())
    }

    fn install(&self, setup: &Path, product_id: &str, _working_dir: &Path) -> io::Result<i32> {
        self.0
            .lock()
            .unwrap()
            .push(format!("{} install {product_id}", setup.display()));
        Ok(0)
    }
}

/// Relative path -> (size, first bytes) for every file below `root`, to compare trees.
fn snapshot(root: &Path) -> BTreeMap<String, (u64, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, (u64, Vec<u8>)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().display().to_string();
            if path.is_dir() {
                out.insert(format!("{relative}\\"), (0, Vec::new()));
                walk(root, &path, out);
            } else {
                out.insert(
                    relative,
                    (fs::metadata(&path).unwrap().len(), fs::read(&path).unwrap()),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    if root.exists() {
        walk(root, root, &mut out);
    }
    out
}

fn fake_game(dir: &Path) {
    fs::create_dir_all(dir.join("plugins").join("easyanticheat")).unwrap();
    fs::write(dir.join("Generals.exe"), b"MZ original game").unwrap();
    fs::write(dir.join("W3DZH.big"), b"BIGF original data").unwrap();
    fs::write(dir.join("MyNotes.txt"), b"user file, must survive").unwrap();
    fs::write(
        dir.join("GeneralsOnlineZH_30.exe"),
        b"old client, delete rule",
    )
    .unwrap();
}

fn stage(staging: &Path, archive: &Path) -> usize {
    extract::extract_safely(archive, &staging.join("payload"), &Cancel::new()).unwrap()
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let [archive, manifest, sandbox, rest @ ..] = args.as_slice() else {
        eprintln!("usage: real_package <package.zip> <manifest.json> <sandbox> [execrc_60]");
        std::process::exit(2);
    };
    let gate: Option<u32> = rest.first().map(|v| v.parse().unwrap());
    let (archive, sandbox) = (PathBuf::from(archive), PathBuf::from(sandbox));
    let settings = UpdaterSettings::load_validated().unwrap();
    let manifest = UpdateManifest::parse(&fs::read(manifest).unwrap()).unwrap();
    let release = manifest.release_identity(&settings);
    println!(
        "manifest: version {} -> release {release}",
        manifest.version
    );

    // 1. Extraction.
    let staging = sandbox.join("staging");
    let extracted = stage(&staging, &archive);
    println!("extracted {extracted} files");

    // 2. Planning.
    let game = sandbox.join("game");
    let documents = sandbox.join("docs").join(apply::DOCUMENTS_DATA_NAME);
    fake_game(&game);
    fs::create_dir_all(&documents).unwrap();
    let planned =
        plan::plan_files(&staging.join("payload"), &game, &documents, &settings, true).unwrap();
    let to_docs = planned
        .iter()
        .filter(|p| p.destination.starts_with(&documents))
        .count();
    println!(
        "planned {} files: {} into the game folder, {to_docs} into documents, {} skipped",
        planned.len(),
        planned.len() - to_docs,
        extracted - planned.len()
    );

    // 3. Apply.
    let eac = FakeEac(Mutex::new(Vec::new()));
    let env = ApplyEnv {
        settings: &settings,
        eac: &eac,
        game_running: &|| false,
        control_bar_files: Vec::new(),
        restart_marker: Some(sandbox.join("restart-required")),
        faults: None,
    };
    let request = ApplyRequest {
        staging: staging.clone(),
        target: game.clone(),
        documents: documents.clone(),
        version: release.clone(),
        install_eac: true,
        install_eos: false,
        mode: Mode::Interactive,
    };
    match apply::apply_staged(&request, &env) {
        Ok(outcome) => println!("apply ok: {outcome:?}"),
        Err(failure) => panic!("apply failed: {failure:?}"),
    }
    println!("eac calls: {:?}", eac.0.lock().unwrap());
    let kept = game.join("MyNotes.txt").exists();
    let deleted = !game.join("GeneralsOnlineZH_30.exe").exists();
    println!("user file kept: {kept}; delete rule applied: {deleted}");
    println!(
        "marker: {:?}; embedded identity: {:?}",
        version::marker_identity(&game, &settings),
        version::embedded_identity(&game, &settings)
    );
    println!(
        "inventory present: {}",
        game.join(".generalsonline-files.json").is_file()
    );
    if let Some(crc) = gate {
        println!(
            "installed exe matches server gate {crc}: {}",
            check::executable_matches_gate(&game, &settings, crc)
        );
    }
    println!(
        "update still required: {}",
        check::update_required(&game, &settings, &manifest, gate)
    );
    let leftovers: Vec<_> = fs::read_dir(&game)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("rollback") || n.contains("journal") || n.ends_with(".lock"))
        .collect();
    println!("journal/backup leftovers: {leftovers:?}");

    // 4. Forced failure: a directory squats on a destination file, so its copy fails mid-way.
    let game2 = sandbox.join("game2");
    let documents2 = sandbox.join("docs2").join(apply::DOCUMENTS_DATA_NAME);
    fake_game(&game2);
    fs::create_dir_all(&documents2).unwrap();
    fs::create_dir_all(game2.join("sentry.dll").join("squatter")).unwrap();
    let before = (snapshot(&game2), snapshot(&documents2));
    let staging2 = sandbox.join("staging2");
    stage(&staging2, &archive);
    let request2 = ApplyRequest {
        staging: staging2,
        target: game2.clone(),
        documents: documents2.clone(),
        ..request
    };
    match apply::apply_staged(&request2, &env) {
        Ok(outcome) => println!("forced failure did NOT fail: {outcome:?}"),
        Err(failure) => {
            let after = (snapshot(&game2), snapshot(&documents2));
            println!(
                "forced failure: changed={} restored={} error={}",
                failure.changed, failure.restored, failure.error
            );
            println!("tree identical after rollback: {}", before == after);
        }
    }
}
