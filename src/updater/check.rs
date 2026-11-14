//! `IsUpdateRequired` (spec 4.3, `LauncherUpdateService.cs:216-258`).

use super::UpdateManifest;
use crate::{config::UpdaterSettings, fsutil, version};
use std::{fs, path::Path};

/// The marker file is a single short line.
const MAXIMUM_MARKER_BYTES: u64 = 64 * 1024;

/// An update is required when the server gate approved a CRC and `GeneralsOnlineZH_60.exe` is
/// missing or has a different CRC-32, or else when the installed identity differs from the
/// manifest identity (case-insensitive).
///
/// The installed identity here is the trimmed `.generalsonline-version` marker; only when the
/// marker cannot be read is the embedded identity used. (Display prefers the embedded identity;
/// that asymmetry is the C# behaviour.)
pub fn update_required(
    game_dir: &Path,
    settings: &UpdaterSettings,
    manifest: &UpdateManifest,
    approved_crc: Option<u32>,
) -> bool {
    if let Some(crc) = approved_crc
        && !executable_matches_gate(game_dir, settings, crc)
    {
        return true;
    }
    let release = manifest.release_identity(settings);
    match read_marker(game_dir, settings) {
        Some(installed) => !equals_ignore_case(&installed, &release),
        None => version::embedded_identity(game_dir, settings)
            .is_none_or(|embedded| !equals_ignore_case(&embedded, &release)),
    }
}

/// `InstalledExecutableMatchesServerGate`.
pub fn executable_matches_gate(game_dir: &Path, settings: &UpdaterSettings, crc: u32) -> bool {
    // The installed client, old or renamed (odd/tasks/client-rename.md S2).
    let file =
        crate::process::installed_name(game_dir, &settings.server_version_gate.installed_file);
    let Ok(path) = fsutil::resolve_below(game_dir, &file) else {
        return false;
    };
    path.is_file() && fsutil::crc32_file(&path).is_ok_and(|actual| actual == crc)
}

/// `File.ReadAllText(marker).Trim()`: `None` only when the file cannot be read. An empty marker
/// is a (mismatching) identity, as in C#.
fn read_marker(game_dir: &Path, settings: &UpdaterSettings) -> Option<String> {
    let path = game_dir.join(&settings.installed_version_file);
    if fs::metadata(&path).ok()?.len() > MAXIMUM_MARKER_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(text.trim_start_matches('\u{feff}').trim().to_owned())
}

fn equals_ignore_case(a: &str, b: &str) -> bool {
    a.to_uppercase() == b.to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::testkit::manifest_json;

    fn settings() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    fn manifest(identity: &str) -> UpdateManifest {
        UpdateManifest::parse(
            manifest_json(
                &format!("https://cdn/GeneralsOnline_portable_{identity}.zip"),
                1,
                &"A".repeat(64),
            )
            .as_bytes(),
        )
        .unwrap()
    }

    /// An executable whose embedded identity is `identity`.
    fn exe_bytes(identity: &str) -> Vec<u8> {
        let mut bytes = vec![0u8, 1, 2, 0xFF];
        bytes.extend_from_slice(identity.as_bytes());
        bytes.extend_from_slice(b"\0\0Version:ProductTitle\0");
        bytes
    }

    #[test]
    fn marker_is_preferred_over_the_embedded_identity() {
        let s = settings();
        let game = tempfile::tempdir().unwrap();
        fs::write(
            game.path().join("GeneralsOnlineZH_60.exe"),
            exe_bytes("111111"),
        )
        .unwrap();
        fs::write(
            game.path().join(".generalsonline-version"),
            "\u{feff} 240117_qfe2 \r\n",
        )
        .unwrap();
        assert!(!update_required(
            game.path(),
            &s,
            &manifest("240117_QFE2"),
            None
        ));
        assert!(update_required(game.path(), &s, &manifest("240118"), None));
        // An empty marker mismatches; it does not fall back.
        fs::write(game.path().join(".generalsonline-version"), "  ").unwrap();
        assert!(update_required(game.path(), &s, &manifest("111111"), None));
    }

    #[test]
    fn embedded_identity_is_used_without_a_marker() {
        let s = settings();
        let game = tempfile::tempdir().unwrap();
        // Neither marker nor executable: required.
        assert!(update_required(game.path(), &s, &manifest("240117"), None));
        fs::write(
            game.path().join("GeneralsOnlineZH_60.exe"),
            exe_bytes("240117"),
        )
        .unwrap();
        assert!(!update_required(game.path(), &s, &manifest("240117"), None));
        assert!(update_required(game.path(), &s, &manifest("240118"), None));
    }

    /// The gate reads the installed client: the renamed exe when it is there, else the legacy one.
    #[test]
    fn server_gate_reads_the_installed_client_old_or_new() {
        let s = settings();
        let game = tempfile::tempdir().unwrap();
        let old = exe_bytes("240117");
        fs::write(game.path().join("GeneralsOnlineZH_60.exe"), &old).unwrap();
        assert!(executable_matches_gate(
            game.path(),
            &s,
            fsutil::crc32_bytes(&old)
        ));
        let new = [exe_bytes("240118"), b"renamed".to_vec()].concat();
        fs::write(game.path().join("genonline_zerohour.exe"), &new).unwrap();
        assert!(executable_matches_gate(
            game.path(),
            &s,
            fsutil::crc32_bytes(&new)
        ));
        assert!(!executable_matches_gate(
            game.path(),
            &s,
            fsutil::crc32_bytes(&old)
        ));
    }

    #[test]
    fn server_gate_overrides_a_matching_identity() {
        let s = settings();
        let game = tempfile::tempdir().unwrap();
        let exe = exe_bytes("240117");
        fs::write(game.path().join("GeneralsOnlineZH_60.exe"), &exe).unwrap();
        fs::write(game.path().join(".generalsonline-version"), "240117").unwrap();
        let crc = fsutil::crc32_bytes(&exe);
        assert!(!update_required(
            game.path(),
            &s,
            &manifest("240117"),
            Some(crc)
        ));
        assert!(update_required(
            game.path(),
            &s,
            &manifest("240117"),
            Some(crc ^ 1)
        ));
        // The gate passing does not hide an identity mismatch.
        assert!(update_required(
            game.path(),
            &s,
            &manifest("240118"),
            Some(crc)
        ));
        fs::remove_file(game.path().join("GeneralsOnlineZH_60.exe")).unwrap();
        assert!(update_required(
            game.path(),
            &s,
            &manifest("240117"),
            Some(crc)
        ));
    }

    #[test]
    fn crc_is_the_ieee_variant() {
        // Standard check value of CRC-32/ISO-HDLC.
        assert_eq!(fsutil::crc32_bytes(b"123456789"), 0xCBF4_3926);
    }
}
