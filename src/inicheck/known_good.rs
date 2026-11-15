//! Known-good fingerprints of the retail INI archives.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::inicheck::engine::{Source, is_crc_relevant_for};

#[derive(Debug, Deserialize)]
pub struct ArchiveFingerprint {
    pub archive_sha256: String,
    pub archive_bytes: u64,
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub zh: ArchiveFingerprint,
    pub generals: ArchiveFingerprint,
}

pub fn manifest() -> &'static Manifest {
    static M: OnceLock<Manifest> = OnceLock::new();
    M.get_or_init(|| {
        serde_json::from_str(include_str!("data/known_good.json")).expect("embedded manifest")
    })
}

/// Which retail archive an archive should equal. A Zero Hour install also
/// carries Generals' `INI.big` (Steam: `ZH_Generals\INI.big`, or the Generals
/// folder fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reference {
    ZeroHour,
    Generals,
}

pub fn reference_for(reference: Reference) -> &'static ArchiveFingerprint {
    match reference {
        Reference::ZeroHour => &manifest().zh,
        Reference::Generals => &manifest().generals,
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Verification {
    /// Every INI file the checksum reads is identical to retail.
    Original { identical_files: usize },
    /// Content differs from retail.
    Modified {
        changed: Vec<String>,
        added: Vec<String>,
        missing: Vec<String>,
    },
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Compares the CRC-relevant files of `src` against the retail reference (Zero Hour's list of
/// INI files).
pub fn verify(reference: Reference, src: &Source) -> Verification {
    verify_for(Reference::ZeroHour, reference, src)
}

/// [`verify`] with the INI files `game` reads (a missing reference file counts only when `game`
/// reads it).
pub fn verify_for(game: Reference, reference: Reference, src: &Source) -> Verification {
    verify_against_for(game, reference_for(reference), src)
}

/// [`verify`] against any fingerprint (the retail check takes its reference as a parameter, so
/// tests can pass the fingerprint of synthetic files).
pub fn verify_against(refp: &ArchiveFingerprint, src: &Source) -> Verification {
    verify_against_for(Reference::ZeroHour, refp, src)
}

/// [`verify_against`] with the INI files `game` reads.
pub fn verify_against_for(
    game: Reference,
    refp: &ArchiveFingerprint,
    src: &Source,
) -> Verification {
    let mut changed = Vec::new();
    let mut added = Vec::new();
    let mut same = 0;
    for (key, data) in &src.files {
        match refp.files.get(key) {
            Some(h) if *h == hex(&Sha256::digest(data.bytes.as_slice())) => same += 1,
            Some(_) => changed.push(data.path.clone()),
            None => added.push(data.path.clone()),
        }
    }
    let missing: Vec<String> = refp
        .files
        .keys()
        .filter(|k| is_crc_relevant_for(game, k) && !src.files.contains_key(*k))
        .cloned()
        .collect();
    if changed.is_empty() && added.is_empty() && missing.is_empty() {
        Verification::Original {
            identical_files: same,
        }
    } else {
        Verification::Modified {
            changed,
            added,
            missing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_loads_and_has_core_files() {
        let m = manifest();
        assert!(
            m.zh.files.contains_key("data\\ini\\default\\gamedata.ini")
                || m.zh.files.contains_key("data\\ini\\gamedata.ini")
        );
        assert!(m.generals.files.len() > 50);
        assert_eq!(
            m.zh.archive_sha256,
            "8ecfe5ebc7d4a81f0611f4e7a8addb77423d558373acca365d6ce19f16f54a43"
        );
        assert_eq!(
            m.generals.archive_sha256,
            "bff8d621088b25fd8b041c8acca020a020fabc66f972ab2bd131fc67d905a72c"
        );
    }
}
