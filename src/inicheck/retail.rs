//! The retail check that setup runs tells whether a game folder's INI files are the ones the retail game shipped.
//! Unlike [`crate::inicheck::health`], the Generals Online check with the community patch, this check needs no Generals Online files and reads no user data folder, community patch or `-mod` archive.
//! It reads only the game folder and, for Zero Hour, the Generals folder that the game also loads.
//! Both games are judged by the game's own INI checksum.

use std::path::{Path, PathBuf};

use crate::inicheck::analysis::{analyze_against, hex, standard_role};
use crate::inicheck::check::movable_files;
use crate::inicheck::engine::Exclusions;
use crate::inicheck::fix::{self, Move};
use crate::inicheck::install;
use crate::inicheck::known_good::{
    ArchiveFingerprint, Reference, Verification, reference_for, verify_against_for,
};
use crate::inicheck::scan::{Fallback, Scan, scan_client_for};

/// Generals' own INI archive, in the game folder itself.
pub const GENERALS_INI_ARCHIVE: &str = "INI.big";

/// The INI files of one game folder, compared with retail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetailHealth {
    /// The game loads the retail INI files.
    Retail,
    /// Extra or loose files make the game differ from retail, and moving them aside
    /// fixes it.
    Movable { files: Vec<PathBuf> },
    /// A standard retail archive itself differs, for example `INIZH.big` or `INI.big`, and it is
    /// never moved aside because the player verifies the game files in Steam or the EA app.
    ArchiveChanged { archive: PathBuf },
    /// No verdict, and `reason` says why.
    Unknown { reason: String },
}

/// What the game folder is compared with.
#[derive(Clone, Copy, Debug)]
pub struct RetailReference<'a> {
    pub zero_hour_crc: u32,
    /// The retail Generals INI checksum, in Generals' load order.
    pub generals_crc: u32,
    pub zero_hour: &'a ArchiveFingerprint,
    pub generals: &'a ArchiveFingerprint,
}

impl RetailReference<'static> {
    /// The real reference, built from `RETAIL_CRC`, `GENERALS_RETAIL_CRC` and `data/known_good.json`.
    pub fn known_good() -> Self {
        Self {
            zero_hour_crc: crate::inicheck::engine::RETAIL_CRC,
            generals_crc: crate::inicheck::engine::GENERALS_RETAIL_CRC,
            zero_hour: reference_for(Reference::ZeroHour),
            generals: reference_for(Reference::Generals),
        }
    }
}

#[derive(Clone, Debug)]
pub struct RetailRequest<'a> {
    pub game: Reference,
    pub game_dir: PathBuf,
    /// The Generals folder comes from the registry, like the game does, and only Zero Hour uses it.
    pub fallback: Fallback,
    pub reference: RetailReference<'a>,
    /// The `settings.client.json` whose data settings the client applies, `None` for the game as shipped.
    pub client_json: Option<PathBuf>,
}

/// Zero Hour reads the Generals folder from the registry, like the game does.
pub fn request(game_dir: &Path, game: Reference) -> RetailRequest<'static> {
    RetailRequest {
        game,
        game_dir: game_dir.to_path_buf(),
        fallback: match game {
            Reference::ZeroHour => Fallback::Auto,
            Reference::Generals => Fallback::None,
        },
        reference: RetailReference::known_good(),
        client_json: None,
    }
}

pub fn check(game_dir: &Path, game: Reference) -> RetailHealth {
    check_with(&request(game_dir, game))
}

/// Takes any request, so tests can pass their own reference and no registry fallback.
pub fn check_with(req: &RetailRequest) -> RetailHealth {
    examine(req).health
}

/// A verdict, plus the other folders that files may be moved out of, which is the Generals folder for Zero Hour.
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

fn zero_hour(req: &RetailRequest) -> Examined {
    if !install::looks_like_install(&req.game_dir) {
        return unknown(format!(
            "{} doesn't look like a Zero Hour folder (INIZH.big is missing).",
            req.game_dir.display()
        ));
    }
    let scan = scan_client_for(
        Reference::ZeroHour,
        &req.game_dir,
        req.fallback.clone(),
        req.client_json.clone(),
    );
    let extra_roots: Vec<PathBuf> = scan.generals_root.iter().cloned().collect();
    let health = by_checksum(req, &scan, req.reference.zero_hour_crc);
    Examined {
        health,
        extra_roots,
    }
}

/// The archives come from the game folder only, with no second folder and no `Data\INI\INIZH.big` skip, and its own `INI.big` is the standard archive.
fn generals(req: &RetailRequest) -> Examined {
    let scan = scan_client_for(
        Reference::Generals,
        &req.game_dir,
        Fallback::None,
        req.client_json.clone(),
    );
    let has_ini_big = scan
        .setup
        .phase_a
        .iter()
        .any(|&id| standard_role(&scan, id).is_some());
    if !has_ini_big {
        return unknown(format!(
            "{} doesn't look like a Generals folder ({GENERALS_INI_ARCHIVE} is missing).",
            req.game_dir.display()
        ));
    }
    by_checksum(req, &scan, req.reference.generals_crc).into()
}

/// Returns Retail when the checksum equals `expected`, ArchiveChanged when a standard archive in use differs from its fingerprint or cannot be read, Movable when removing the extra and loose files gives `expected`, and Unknown otherwise.
fn by_checksum(req: &RetailRequest, scan: &Scan, expected: u32) -> RetailHealth {
    let setup = &scan.setup;
    let current = setup.compute(&Exclusions::default());
    if current.crc == expected {
        return RetailHealth::Retail;
    }
    let mut standard = Vec::new();
    for &id in &setup.phase_a {
        let Some(role) = standard_role(scan, id) else {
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
                verify_against_for(setup.game, fingerprint, source),
                Verification::Modified { .. }
            );
        if source.error.is_some() || modified {
            return RetailHealth::ArchiveChanged {
                archive: source.location.clone(),
            };
        }
    }
    let report = analyze_against(scan, expected);
    let files: Vec<PathBuf> = movable_files(&report)
        .into_iter()
        .filter(|file| !standard.contains(file))
        .collect();
    if !files.is_empty() && report.all_removed_crc.as_deref() == Some(hex(expected).as_str()) {
        return RetailHealth::Movable { files };
    }
    RetailHealth::Unknown {
        reason: format!(
            "The INI checksum is {}, retail is {}, and no file setup can move aside explains it.",
            report.crc,
            hex(expected)
        ),
    }
}

/// Moves aside only the files that a fresh retail check names.
pub fn fix(game_dir: &Path, game: Reference) -> Result<Vec<Move>, String> {
    fix_with(&request(game_dir, game))
}

/// Only a fresh Movable verdict moves anything, and it refuses while the game runs from these folders.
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
