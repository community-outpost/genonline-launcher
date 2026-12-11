//! The legacy player and its hook with a stand-in client (`legacy_player/probe.cpp`, built by
//! build.rs): the client's working folder becomes the retail folder, its `Maps` and
//! `GeneralsOnlineGameData` stay its own, and its Documents folder is the sandbox.

#![cfg(all(windows, legacy_player))]

use genonline_launcher::game::legacy_player::{self, Folders, HOOK_DLL, PLAYER_EXE};
use std::{fs, path::Path, process::Command};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn the_hook_moves_the_client_to_retail_and_into_the_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let folders = Folders::new(&dir.path().join("local"));
    let player = legacy_player::install_player(&folders).unwrap();
    let client = folders.client("probe");
    fs::create_dir_all(&client).unwrap();
    let probe = client.join("probe.exe");
    fs::copy(concat!(env!("OUT_DIR"), "/legacy_probe.exe"), &probe).unwrap();
    write(&client.join(r"Maps\probe\probe.txt"), "client map");
    write(
        &client.join(r"GeneralsOnlineGameData\probe.txt"),
        "client data",
    );
    let retail = dir.path().join("retail");
    write(&retail.join("retail.txt"), "retail");
    write(&retail.join(r"Maps\probe\probe.txt"), "retail map");
    write(&retail.join(r"Maps\other\other.map"), "retail map");
    // Older clients move this file into their Documents settings; the client has none of its own.
    write(
        &retail.join("GeneralsOnline_settings.json"),
        "retail settings",
    );
    let documents = folders.documents();
    fs::create_dir_all(&documents).unwrap();
    let report = dir.path().join("report.txt");

    let status = Command::new(player.join(PLAYER_EXE))
        .arg(player.join(HOOK_DLL))
        .arg(&probe)
        .arg(&retail)
        .arg(&documents)
        .arg(&report)
        .status()
        .unwrap();

    assert_eq!(
        status.code(),
        Some(7),
        "the client's exit code passes through"
    );
    let report = fs::read_to_string(&report).unwrap();
    let lines: Vec<&str> = report.lines().collect();
    assert_eq!(
        lines,
        [
            format!("cwd={}", retail.display()).as_str(),
            format!("special={}", documents.display()).as_str(),
            format!("known={}", documents.display()).as_str(),
            "retail.txt=retail",
            r"Maps\probe\probe.txt=client map",
            r"GeneralsOnlineGameData\probe.txt=client data",
            "GeneralsOnline_settings.json=",
            "maps=1",
        ]
    );
}

#[test]
fn without_the_sandbox_the_player_starts_nothing() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetErrorMode(mode: u32) -> u32;
    }
    const SEM_FAILCRITICALERRORS: u32 = 1;
    // A regression that starts the client anyway fails quietly instead of in a message box; the
    // player inherits the error mode.
    // SAFETY: sets this process's error mode, a plain flag.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS) };
    let dir = tempfile::tempdir().unwrap();
    let folders = Folders::new(dir.path());
    let player = legacy_player::install_player(&folders).unwrap();
    let probe = dir.path().join("probe.exe");
    fs::copy(concat!(env!("OUT_DIR"), "/legacy_probe.exe"), &probe).unwrap();
    let report = dir.path().join("report.txt");
    let status = Command::new(player.join(PLAYER_EXE))
        .arg(player.join(HOOK_DLL))
        .arg(&probe)
        .arg("")
        .arg("")
        .arg(&report)
        .status()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(6),
        "the player refuses without the sandbox"
    );
    assert!(!report.exists(), "the client did not run");
}
