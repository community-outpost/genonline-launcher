//! Installed-version facts that can be computed locally and cheaply (porting spec sections 4.3
//! and 6.1): the embedded release identity of `GeneralsOnlineZH_60.exe`, the
//! `.generalsonline-version` marker and the Community Patch version by SHA-256.
//!
//! An unknown Community Patch hash is reported as "could not verify": resolving it needs the
//! network.

use crate::{config::UpdaterSettings, fsutil, settings::json::GameSettingsFile};
use regex::bytes::RegexBuilder;
use std::{collections::BTreeMap, path::Path};

/// The game executable is a few tens of MiB; refuse to scan anything absurdly large.
const MAXIMUM_EXECUTABLE_BYTES: u64 = 512 * 1024 * 1024;
const MAXIMUM_MARKER_BYTES: u64 = 4096;

/// Scans the installed client's raw bytes for the configured pattern and returns its `version`
/// group.
pub fn embedded_identity(game_dir: &Path, settings: &UpdaterSettings) -> Option<String> {
    let identity = &settings.release_identity;
    let path = fsutil::resolve_below(game_dir, &identity.installed_file).ok()?;
    fsutil::ensure_no_reparse_below(game_dir, &path).ok()?;
    let bytes = fsutil::read_limited(&path, MAXIMUM_EXECUTABLE_BYTES).ok()?;
    scan_identity(&bytes, &identity.installed_pattern)
}

/// Applies the identity pattern to raw bytes (ASCII-only, case-insensitive).
pub fn scan_identity(bytes: &[u8], pattern: &str) -> Option<String> {
    let regex = RegexBuilder::new(pattern)
        .unicode(false)
        .case_insensitive(true)
        .build()
        .ok()?;
    let version = regex.captures(bytes)?.name("version")?;
    std::str::from_utf8(version.as_bytes())
        .ok()
        .map(str::to_owned)
}

/// The trimmed contents of `.generalsonline-version`, if present and sane.
pub fn marker_identity(game_dir: &Path, settings: &UpdaterSettings) -> Option<String> {
    let path = game_dir.join(&settings.installed_version_file);
    let bytes = fsutil::read_limited(&path, MAXIMUM_MARKER_BYTES).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_start_matches('\u{feff}').trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The release identity for display and patch notes: the embedded identity first, then the
/// marker file. The updater's update-required check uses the opposite preference.
/// The legacy client (the release identity's file, `GeneralsOnlineZH_60.exe`) is in `game_dir`.
pub fn legacy_client_installed(game_dir: &Path, settings: &UpdaterSettings) -> bool {
    fsutil::resolve_below(game_dir, &settings.release_identity.installed_file)
        .is_ok_and(|path| path.is_file())
}

pub fn installed_release_identity(game_dir: &Path, settings: &UpdaterSettings) -> Option<String> {
    embedded_identity(game_dir, settings).or_else(|| marker_identity(game_dir, settings))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchStatus {
    Missing,
    Recognized(String),
    /// The file is present and its hash does not match any known release.
    Unrecognized,
    /// The file is present but its version could not be determined (unreadable file, or an
    /// unknown hash that would need a GitHub lookup).
    VerificationUnavailable,
}

impl PatchStatus {
    /// True for Missing and Unrecognized.
    pub fn requires_repair(&self) -> bool {
        matches!(self, Self::Missing | Self::Unrecognized)
    }
}

/// The "repair recommended" condition of the Community Patch: the patch is turned on in
/// `settings.json` and its status is Missing or Unrecognized. "Could not verify"
/// never recommends a repair.
pub fn community_patch_repair_recommended(status: &PatchStatus, enabled: bool) -> bool {
    enabled && status.requires_repair()
}

/// `data_packs.use_community_data_patch`, true when `settings.json` is missing or unreadable.
pub fn community_patch_enabled(settings: Option<&GameSettingsFile>) -> bool {
    settings.is_none_or(|s| s.data_packs.use_community_data_patch)
}

/// Known hashes: the embedded `hash_versions` merged with the local cache
/// (`community-patch-versions.json`, `{ "<SHA-256>": "<version>" }`). Invalid cache entries
/// are ignored; keys compare case-insensitively.
pub fn known_patch_hashes(settings: &UpdaterSettings, cache: &Path) -> BTreeMap<String, String> {
    let mut known: BTreeMap<String, String> = settings
        .community_patch
        .hash_versions
        .iter()
        .map(|(hash, version)| (hash.to_ascii_uppercase(), version.clone()))
        .collect();
    if let Ok(bytes) = fsutil::read_limited(cache, 1024 * 1024)
        && let Ok(cached) = serde_json::from_slice::<BTreeMap<String, String>>(&bytes)
    {
        for (hash, version) in cached {
            let valid = hash.len() == 64
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
                && !version.trim().is_empty();
            if valid {
                known.entry(hash.to_ascii_uppercase()).or_insert(version);
            }
        }
    }
    known
}

/// The Community Patch status without network resolution. `documents_data` is the Documents data directory.
pub fn community_patch_status(
    documents_data: &Path,
    settings: &UpdaterSettings,
    cache: &Path,
) -> PatchStatus {
    let Ok(path) = fsutil::resolve_below(documents_data, &settings.community_patch.file) else {
        return PatchStatus::VerificationUnavailable;
    };
    if !path.is_file() {
        return PatchStatus::Missing;
    }
    let Ok(hash) = fsutil::sha256_file_hex_upper(&path) else {
        return PatchStatus::VerificationUnavailable;
    };
    match known_patch_hashes(settings, cache).get(&hash) {
        Some(version) => PatchStatus::Recognized(version.clone()),
        None => PatchStatus::VerificationUnavailable,
    }
}

/// Everything the launcher home shows about the installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledFacts {
    pub release: Option<String>,
    pub patch: PatchStatus,
}

pub fn gather_facts(
    game_dir: &Path,
    documents_data: &Path,
    settings: &UpdaterSettings,
    patch_cache: &Path,
) -> InstalledFacts {
    InstalledFacts {
        release: installed_release_identity(game_dir, settings),
        patch: community_patch_status(documents_data, settings, patch_cache),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_legacy_client_is_found_by_its_exe() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!legacy_client_installed(dir.path(), &settings()));
        fs::write(dir.path().join("GeneralsOnlineZH_60.exe"), b"MZ").unwrap();
        assert!(legacy_client_installed(dir.path(), &settings()));
        assert!(!legacy_client_installed(
            &dir.path().join("missing"),
            &settings()
        ));
    }

    fn settings() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    fn exe_with(version_text: &[u8]) -> Vec<u8> {
        let mut bytes = b"MZ\x90\x00\x03\x00\x00\x00 padding ".to_vec();
        bytes.extend((0u8..=255).cycle().take(2000));
        bytes.extend_from_slice(version_text);
        bytes.extend((0u8..=255).cycle().take(500));
        bytes
    }

    #[test]
    fn identity_is_read_from_raw_executable_bytes() {
        let s = settings();
        let pattern = &s.release_identity.installed_pattern;
        let exe = exe_with(b"240117_QFE2\x00\x00Version:ProductTitle");
        assert_eq!(scan_identity(&exe, pattern).as_deref(), Some("240117_QFE2"));
        let plain = exe_with(b"123456\x01Version:ProductTitle");
        assert_eq!(scan_identity(&plain, pattern).as_deref(), Some("123456"));
        // Case-insensitive.
        let lower = exe_with(b"123456_qfe3\x00version:producttitle");
        assert_eq!(
            scan_identity(&lower, pattern).as_deref(),
            Some("123456_qfe3")
        );
        assert_eq!(scan_identity(&exe_with(b"no identity here"), pattern), None);
        // More than 32 filler bytes between version and marker does not match.
        let far = exe_with(&[b"123456".as_slice(), &[b'x'; 40], b"Version:ProductTitle"].concat());
        assert_eq!(scan_identity(&far, pattern), None);
    }

    #[test]
    fn identity_prefers_embedded_over_marker() {
        let s = settings();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(installed_release_identity(dir.path(), &s), None);
        fs::write(
            dir.path().join(".generalsonline-version"),
            "\u{feff}  999999\r\n",
        )
        .unwrap();
        assert_eq!(
            installed_release_identity(dir.path(), &s).as_deref(),
            Some("999999")
        );
        fs::write(
            dir.path().join("GeneralsOnlineZH_60.exe"),
            exe_with(b"240101\x00Version:ProductTitle"),
        )
        .unwrap();
        assert_eq!(
            installed_release_identity(dir.path(), &s).as_deref(),
            Some("240101")
        );
        assert_eq!(marker_identity(dir.path(), &s).as_deref(), Some("999999"));
        // A renamed client next to the old one is not read.
        fs::write(
            dir.path().join("genonline_zerohour.exe"),
            exe_with(b"260101\x00Version:ProductTitle"),
        )
        .unwrap();
        assert_eq!(
            installed_release_identity(dir.path(), &s).as_deref(),
            Some("240101")
        );
    }

    #[test]
    fn empty_or_oversized_marker_is_ignored() {
        let s = settings();
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".generalsonline-version"), "  \r\n").unwrap();
        assert_eq!(marker_identity(dir.path(), &s), None);
        fs::write(dir.path().join(".generalsonline-version"), vec![b'1'; 5000]).unwrap();
        assert_eq!(marker_identity(dir.path(), &s), None);
    }

    fn patch_file(docs: &Path, contents: &[u8]) {
        let path = docs
            .join("GeneralsOnlineGameData")
            .join("500_900_CommunityPatch_CoreINI.big");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn community_patch_statuses() {
        let s = settings();
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache.json");
        assert_eq!(
            community_patch_status(dir.path(), &s, &cache),
            PatchStatus::Missing
        );
        assert!(PatchStatus::Missing.requires_repair());
        patch_file(dir.path(), b"some unknown build");
        let unknown = community_patch_status(dir.path(), &s, &cache);
        assert_eq!(unknown, PatchStatus::VerificationUnavailable);
        assert!(!unknown.requires_repair());
        // A hash from the local cache is recognised.
        let hash = fsutil::sha256_hex_upper(b"some unknown build");
        fs::write(&cache, format!("{{\"{}\":\"2.5.0\"}}", hash.to_lowercase())).unwrap();
        assert_eq!(
            community_patch_status(dir.path(), &s, &cache),
            PatchStatus::Recognized("2.5.0".into())
        );
    }

    #[test]
    fn embedded_hashes_are_recognised_and_bad_cache_entries_ignored() {
        let s = settings();
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache.json");
        fs::write(
            &cache,
            r#"{"short":"1","6A02ACA9AEBE6602B3E4BB76BF6E2CF35086A33FEC7C6F000D8E7A4048629775":"override","BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB":" "}"#,
        )
        .unwrap();
        let known = known_patch_hashes(&s, &cache);
        assert_eq!(known.len(), 2, "invalid cache entries are dropped");
        assert_eq!(
            known["6A02ACA9AEBE6602B3E4BB76BF6E2CF35086A33FEC7C6F000D8E7A4048629775"], "1.0.1",
            "embedded versions win over the cache"
        );
        // Malformed cache files are ignored wholesale.
        fs::write(&cache, "{").unwrap();
        assert_eq!(known_patch_hashes(&s, &cache).len(), 2);
    }

    #[test]
    fn repair_is_recommended_for_a_missing_or_unrecognized_patch_that_is_enabled() {
        let recognized = PatchStatus::Recognized("v1".into());
        for (status, enabled, expected) in [
            (PatchStatus::Missing, true, true),
            (PatchStatus::Unrecognized, true, true),
            (PatchStatus::VerificationUnavailable, true, false),
            (recognized.clone(), true, false),
            // A patch the user turned off never asks for a repair.
            (PatchStatus::Missing, false, false),
            (PatchStatus::Unrecognized, false, false),
            (recognized, false, false),
        ] {
            assert_eq!(
                community_patch_repair_recommended(&status, enabled),
                expected,
                "{status:?} enabled={enabled}"
            );
        }
    }

    #[test]
    fn the_patch_is_enabled_unless_settings_json_says_otherwise() {
        assert!(community_patch_enabled(None));
        let mut settings = GameSettingsFile::default();
        assert!(community_patch_enabled(Some(&settings)));
        settings.data_packs.use_community_data_patch = false;
        assert!(!community_patch_enabled(Some(&settings)));
    }

    #[test]
    fn facts_combine_both_sources() {
        let s = settings();
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let facts = gather_facts(game.path(), docs.path(), &s, &docs.path().join("c.json"));
        assert_eq!(
            facts,
            InstalledFacts {
                release: None,
                patch: PatchStatus::Missing
            }
        );
    }
}
