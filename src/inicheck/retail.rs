//! The retail check setup runs (S14, `docs/INI_CHECK.md` §7): are a game folder's INI files the
//! ones the retail game shipped? Unlike [`crate::inicheck::health`] (the Generals Online check,
//! with the community patch) it needs no Generals Online files: it reads no user data folder, no
//! community patch and no `-mod` archive, only the game folder (and, for Zero Hour, the Generals
//! folder the game also loads).

use std::path::{Path, PathBuf};

use crate::inicheck::analysis::{analyze_against, hex, standard_role};
use crate::inicheck::check::movable_files;
use crate::inicheck::engine::{Exclusions, Source, SourceKind};
use crate::inicheck::fix::{self, Move};
use crate::inicheck::install;
use crate::inicheck::known_good::{
    ArchiveFingerprint, Reference, Verification, reference_for, verify_against,
};
use crate::inicheck::paths::normalize_key;
use crate::inicheck::scan::{Fallback, scan_retail};

/// Generals' own INI archive, in the game folder itself.
pub const GENERALS_INI_ARCHIVE: &str = "INI.big";

/// The INI files of one game folder, compared with retail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetailHealth {
    /// The game loads the retail INI files.
    Retail,
    /// Extra or loose files make the game differ from retail; moving them aside fixes it.
    Movable { files: Vec<PathBuf> },
    /// A standard retail archive itself differs (for example `INIZH.big` or `INI.big`). It is
    /// never moved aside: the player verifies the game files in Steam or the EA app.
    ArchiveChanged { archive: PathBuf },
    /// No verdict (the reason).
    Unknown { reason: String },
}

/// What the game folder is compared with.
#[derive(Clone, Copy, Debug)]
pub struct RetailReference<'a> {
    /// The retail Zero Hour INI checksum.
    pub zero_hour_crc: u32,
    /// The per-file fingerprints of the retail `INIZH.big` and Generals' `INI.big`.
    pub zero_hour: &'a ArchiveFingerprint,
    pub generals: &'a ArchiveFingerprint,
}

impl RetailReference<'static> {
    /// The real reference: `RETAIL_CRC` and `data/known_good.json`.
    pub fn known_good() -> Self {
        Self {
            zero_hour_crc: crate::inicheck::engine::RETAIL_CRC,
            zero_hour: reference_for(Reference::ZeroHour),
            generals: reference_for(Reference::Generals),
        }
    }
}

/// One retail check.
#[derive(Clone, Debug)]
pub struct RetailRequest<'a> {
    /// Which game the folder holds.
    pub game: Reference,
    pub game_dir: PathBuf,
    /// Zero Hour only: where the Generals folder comes from (the registry, like the game).
    pub fallback: Fallback,
    pub reference: RetailReference<'a>,
}

/// The retail check of `game_dir` as the game sees it.
pub fn request(game_dir: &Path, game: Reference) -> RetailRequest<'static> {
    RetailRequest {
        game,
        game_dir: game_dir.to_path_buf(),
        fallback: match game {
            Reference::ZeroHour => Fallback::Auto,
            Reference::Generals => Fallback::None,
        },
        reference: RetailReference::known_good(),
    }
}

/// The retail check of `game_dir`.
pub fn check(game_dir: &Path, game: Reference) -> RetailHealth {
    check_with(&request(game_dir, game))
}

/// [`check`] for any request (tests pass their own reference and no registry fallback).
pub fn check_with(req: &RetailRequest) -> RetailHealth {
    examine(req).health
}

/// A verdict and the other folder files may be moved out of (Zero Hour: the Generals folder).
struct Examined {
    health: RetailHealth,
    extra_roots: Vec<PathBuf>,
}

impl From<RetailHealth> for Examined {
    fn from(health: RetailHealth) -> Self {
        Self {
            health,
            extra_roots: Vec::new(),
        }
    }
}

fn unknown(reason: impl Into<String>) -> Examined {
    RetailHealth::Unknown {
        reason: reason.into(),
    }
    .into()
}

fn examine(req: &RetailRequest) -> Examined {
    if !req.game_dir.is_dir() {
        return unknown(format!(
            "The folder doesn't exist: {}",
            req.game_dir.display()
        ));
    }
    match req.game {
        Reference::ZeroHour => zero_hour(req),
        Reference::Generals => generals(req),
    }
}

/// Zero Hour: the checksum of what the game loads against `RETAIL_CRC`. A standard archive that
/// differs from its fingerprint is ArchiveChanged; otherwise the differential analysis names the
/// extra and loose files whose removal gives the retail checksum.
fn zero_hour(req: &RetailRequest) -> Examined {
    if !install::looks_like_install(&req.game_dir) {
        return unknown(format!(
            "{} doesn't look like a Zero Hour folder (INIZH.big is missing).",
            req.game_dir.display()
        ));
    }
    let scan = scan_retail(&req.game_dir, req.fallback.clone());
    let extra_roots: Vec<PathBuf> = scan.generals_root.iter().cloned().collect();
    let setup = &scan.setup;
    let expected = req.reference.zero_hour_crc;
    let current = setup.compute(&Exclusions::default());
    let examined = |health| Examined {
        health,
        extra_roots: extra_roots.clone(),
    };
    if current.crc == expected {
        return examined(RetailHealth::Retail);
    }
    let mut standard = Vec::new();
    for &id in &setup.phase_a {
        let Some(role) = standard_role(&scan, id) else {
            continue;
        };
        let source = &setup.sources[id];
        standard.push(source.location.clone());
        let fingerprint = match role {
            Reference::ZeroHour => req.reference.zero_hour,
            Reference::Generals => req.reference.generals,
        };
        let in_use = current.files.iter().any(|file| file.winner == id);
        let modified = in_use
            && matches!(
                verify_against(fingerprint, source),
                Verification::Modified { .. }
            );
        if source.error.is_some() || modified {
            return examined(RetailHealth::ArchiveChanged {
                archive: source.location.clone(),
            });
        }
    }
    let report = analyze_against(&scan, expected);
    let files: Vec<PathBuf> = movable_files(&report)
        .into_iter()
        .filter(|file| !standard.contains(file))
        .collect();
    if !files.is_empty() && report.all_removed_crc.as_deref() == Some(hex(expected).as_str()) {
        return examined(RetailHealth::Movable { files });
    }
    examined(RetailHealth::Unknown {
        reason: format!(
            "The INI checksum is {}, retail is {}, and no file setup can move aside explains it.",
            report.crc,
            hex(expected)
        ),
    })
}

/// Generals: there are no Generals checksum rules here (they exist only in the standalone tool's
/// history), so each file is compared with the retail `INI.big` fingerprint instead. `INI.big`
/// must equal it; every other archive and loose INI file that holds a file differing from it, or
/// one retail does not have, is movable, whatever its place in the load order.
fn generals(req: &RetailRequest) -> Examined {
    let scan = scan_retail(&req.game_dir, Fallback::None);
    let setup = &scan.setup;
    let fingerprint = req.reference.generals;
    let standard = setup.phase_a.iter().copied().find(|&id| {
        let source = &setup.sources[id];
        source.kind == SourceKind::GameArchive
            && normalize_key(&source.label) == normalize_key(GENERALS_INI_ARCHIVE)
    });
    let Some(standard) = standard else {
        return unknown(format!(
            "{} doesn't look like a Generals folder ({GENERALS_INI_ARCHIVE} is missing).",
            req.game_dir.display()
        ));
    };
    let source = &setup.sources[standard];
    if source.error.is_some()
        || matches!(
            verify_against(fingerprint, source),
            Verification::Modified { .. }
        )
    {
        return RetailHealth::ArchiveChanged {
            archive: source.location.clone(),
        }
        .into();
    }
    let differs = |source: &Source| match verify_against(fingerprint, source) {
        Verification::Modified { changed, added, .. } => {
            changed.into_iter().chain(added).collect::<Vec<_>>()
        }
        Verification::Original { .. } => Vec::new(),
    };
    let mut files = Vec::new();
    for &id in &setup.phase_a {
        let source = &setup.sources[id];
        if id != standard
            && source.error.is_none()
            && !source.files.is_empty()
            && !differs(source).is_empty()
        {
            files.push(source.location.clone());
        }
    }
    if let Some(loose) = setup.loose {
        let loose = &setup.sources[loose];
        files.extend(differs(loose).iter().map(|path| loose.location.join(path)));
    }
    if files.is_empty() {
        RetailHealth::Retail.into()
    } else {
        RetailHealth::Movable { files }.into()
    }
}

/// Runs the retail check again and moves aside exactly the files it names (with undo).
pub fn fix(game_dir: &Path, game: Reference) -> Result<Vec<Move>, String> {
    fix_with(&request(game_dir, game))
}

/// [`fix`] for any request: only a fresh Movable verdict moves anything; it refuses while the
/// game runs from these folders.
pub fn fix_with(req: &RetailRequest) -> Result<Vec<Move>, String> {
    let examined = examine(req);
    let RetailHealth::Movable { files } = examined.health else {
        return Ok(Vec::new());
    };
    let mut dirs: Vec<&Path> = vec![req.game_dir.as_path()];
    dirs.extend(examined.extra_roots.iter().map(PathBuf::as_path));
    let running = install::game_running(&dirs);
    if !running.is_empty() {
        return Err(format!(
            "Close the game first ({} is running).",
            running.join(", ")
        ));
    }
    fix::move_out(&req.game_dir, &examined.extra_roots, &files).map(|log| log.moves)
}
