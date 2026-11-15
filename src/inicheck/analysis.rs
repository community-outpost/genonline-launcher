//! Verdict, load-order explanation and differential culprit detection.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Serialize;

use crate::inicheck::engine::{
    Computation, Exclusions, GENERALS_RETAIL_CHECKPOINT_CRC, GENERALS_RETAIL_CRC,
    RETAIL_CHECKPOINT_CRC, RETAIL_CRC, STANDARD_INI_ARCHIVE, SourceKind,
};
use crate::inicheck::known_good::{Reference, Verification, verify_for};
use crate::inicheck::paths::normalize_key;
use crate::inicheck::scan::Scan;

/// More loose files than this under one folder are tested as a group.
const LOOSE_INDIVIDUAL_LIMIT: usize = 40;

#[derive(Debug, Clone, Serialize)]
pub struct Expected {
    pub label: String,
    pub crc: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Match,
    Mismatch,
    /// No reference value could be determined.
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Override {
    pub file: String,
    pub instead_of: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceReport {
    pub id: usize,
    pub label: String,
    pub kind: SourceKind,
    pub location: PathBuf,
    /// CRC-relevant INI files in this source.
    pub provides: usize,
    /// Of those, how many the game actually uses (this source wins).
    pub used: usize,
    /// Files used from here that replace the same file in another source.
    pub overrides: Vec<Override>,
    /// Files present here but hidden by a higher-priority source.
    pub hidden: usize,
    pub error: Option<String>,
    pub verification: Option<Verification>,
    /// Phase-A position (load order) or None for patch / mods / loose.
    pub load_position: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileRow {
    pub file: String,
    pub from: String,
    pub instead_of: Vec<String>,
    pub step: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CulpritKind {
    LooseFiles,
    DuplicateIniZh,
    ExtraArchive,
    GeneralsFolderArchive,
    ModArgument,
    ModifiedStandardArchive,
    CorruptArchive,
    PatchDisabled,
    PatchMissing,
    PatchOverridden,
    CaseDuplicate,
    Unexplained,
}

#[derive(Debug, Clone, Serialize)]
pub struct Culprit {
    pub kind: CulpritKind,
    pub title: String,
    /// What it is (one sentence).
    pub what: String,
    /// Why it changes the checksum.
    pub why: String,
    /// The safe action.
    pub action: String,
    /// Removing (or for the patch: enabling) only this fixes the checksum.
    pub fixes_alone: bool,
    /// The checksum without this item (differential result).
    pub crc_without: Option<String>,
    /// Files `--fix` would move out (empty: nothing to move).
    pub movable: Vec<PathBuf>,
    /// The file or folder this is about (shown in monospace), e.g. `!Early.big`.
    pub subject: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffRow {
    pub item: String,
    pub crc_without: String,
    pub changes_crc: bool,
    pub restores_expected: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PatchInfo {
    pub file: String,
    pub size: Option<u64>,
    pub date: Option<String>,
    /// The engine loads it (turned on and not disabled by an argument).
    pub loaded: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub tool_version: String,
    pub game_dir: PathBuf,
    pub user_data: Option<PathBuf>,
    pub generals_folder: Option<PathBuf>,
    pub patch: Option<PatchInfo>,
    pub crc: String,
    pub checkpoint_crc: String,
    pub expected: Vec<Expected>,
    pub verdict: Verdict,
    pub summary: String,
    pub culprits: Vec<Culprit>,
    pub differential: Vec<DiffRow>,
    pub all_removed_crc: Option<String>,
    pub sources: Vec<SourceReport>,
    pub files: Vec<FileRow>,
    pub skipped: Vec<crate::inicheck::scan::SkippedArchive>,
    pub notes: Vec<String>,
}

pub fn hex(v: u32) -> String {
    format!("{v:08X}")
}

/// A thing the differential analysis can take away.
#[derive(Debug, Clone)]
struct Item {
    label: String,
    kind: CulpritKind,
    exclusions: Exclusions,
    movable: Vec<PathBuf>,
    source: Option<usize>,
    loose_count: usize,
}

/// Which retail reference an archive should equal, if it is a standard one. In a Generals scan
/// that is the game folder's own `INI.big`.
pub(crate) fn standard_role(scan: &Scan, id: usize) -> Option<Reference> {
    let s = &scan.setup.sources[id];
    let label = normalize_key(&s.label);
    if scan.setup.game == Reference::Generals {
        return (s.kind == SourceKind::GameArchive
            && label == normalize_key(crate::inicheck::retail::GENERALS_INI_ARCHIVE))
        .then_some(Reference::Generals);
    }
    match s.kind {
        SourceKind::GameArchive if label == "inizh.big" => Some(Reference::ZeroHour),
        SourceKind::GameArchive if label == "zh_generals\\ini.big" => Some(Reference::Generals),
        SourceKind::GeneralsFallbackArchive
            if label == normalize_key("Generals folder: INI.big") =>
        {
            Some(Reference::Generals)
        }
        _ => None,
    }
}

/// An `INIZH.big` that is not the one in the game folder itself (for example a
/// "backup" copy in a subfolder). `Data\INI\INIZH.big` never gets here: the
/// engine ignores it, so the scanner skips it.
fn is_duplicate_ini_zh(scan: &Scan, id: usize) -> bool {
    let s = &scan.setup.sources[id];
    scan.setup.game == Reference::ZeroHour
        && s.kind == SourceKind::GameArchive
        && crate::inicheck::paths::base_name(&s.label).eq_ignore_ascii_case(STANDARD_INI_ARCHIVE)
        && normalize_key(&s.label) != normalize_key(STANDARD_INI_ARCHIVE)
        && standard_role(scan, id).is_none()
}

fn accepted(expected: &[Expected]) -> Vec<String> {
    // Only the primary target counts; the others are shown for context.
    expected
        .first()
        .and_then(|e| e.crc.clone())
        .into_iter()
        .collect()
}

pub fn analyze(scan: &Scan) -> Report {
    analyze_inner(scan, None)
}

/// Like [`analyze`] but judged against a given reference value (tests,
/// custom baselines).
pub fn analyze_against(scan: &Scan, expected_crc: u32) -> Report {
    analyze_inner(scan, Some(expected_crc))
}

fn analyze_inner(scan: &Scan, expected_override: Option<u32>) -> Report {
    let setup = &scan.setup;
    let game = setup.game;
    let none = Exclusions::default();
    let current = setup.compute(&none);
    let mut notes = Vec::new();

    // ---- per-source verification
    let mut verification: BTreeMap<usize, Verification> = BTreeMap::new();
    for id in setup.source_ids() {
        if setup.sources[id].error.is_none()
            && let Some(role) = standard_role(scan, id)
        {
            verification.insert(id, verify_for(game, role, &setup.sources[id]));
        }
    }
    let standard_ok = setup.source_ids().any(|id| {
        standard_role(scan, id) == Some(game)
            && matches!(verification.get(&id), Some(Verification::Original { .. }))
    });

    // ---- removable items
    let mut items: Vec<Item> = Vec::new();
    for id in setup.source_ids() {
        let s = &setup.sources[id];
        if s.files.is_empty() || s.error.is_some() {
            continue;
        }
        let in_setup = setup.phase_a.contains(&id) || setup.mods.contains(&id);
        if !in_setup {
            continue;
        }
        if standard_role(scan, id).is_some() {
            continue;
        }
        let kind = match s.kind {
            SourceKind::ModArchive => CulpritKind::ModArgument,
            SourceKind::GeneralsFallbackArchive => CulpritKind::GeneralsFolderArchive,
            _ if is_duplicate_ini_zh(scan, id) => CulpritKind::DuplicateIniZh,
            _ => CulpritKind::ExtraArchive,
        };
        let movable = if s.kind == SourceKind::ModArchive {
            vec![]
        } else {
            vec![s.location.clone()]
        };
        items.push(Item {
            label: s.label.clone(),
            kind,
            exclusions: Exclusions::source(id),
            movable,
            source: Some(id),
            loose_count: 0,
        });
    }
    if let Some(l) = setup.loose {
        let loose = &setup.sources[l];
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (key, f) in &loose.files {
            // group by the CRC directory step (e.g. Data\INI\Object)
            let parts: Vec<&str> = f.path.split('\\').collect();
            let group = if parts.len() > 3 {
                parts[..3].join("\\")
            } else {
                parts[..parts.len().saturating_sub(1)].join("\\")
            };
            groups.entry(group).or_default().push(key.clone());
        }
        for (group, keys) in groups {
            if keys.len() <= LOOSE_INDIVIDUAL_LIMIT {
                for k in keys {
                    let f = &loose.files[&k];
                    let mut ex = Exclusions::default();
                    ex.loose_files.insert(k.clone());
                    items.push(Item {
                        label: format!("loose file {}", f.path),
                        kind: CulpritKind::LooseFiles,
                        exclusions: ex,
                        movable: vec![loose.location.join(&f.path)],
                        source: None,
                        loose_count: 1,
                    });
                }
            } else {
                let mut ex = Exclusions::default();
                let movable = keys
                    .iter()
                    .map(|k| loose.location.join(&loose.files[k].path))
                    .collect();
                let n = keys.len();
                ex.loose_files.extend(keys);
                items.push(Item {
                    label: format!("loose folder {group}\\ ({n} files)"),
                    kind: CulpritKind::LooseFiles,
                    exclusions: ex,
                    movable,
                    source: None,
                    loose_count: n,
                });
            }
        }
    }

    // ---- clean configuration: everything removable taken away
    let mut clean = Exclusions::default();
    for it in &items {
        clean.sources.extend(it.exclusions.sources.iter().copied());
        clean
            .loose_files
            .extend(it.exclusions.loose_files.iter().cloned());
    }

    // ---- expected values: retail INIZH plus the local community patch (Generals: retail only)
    let retail = match game {
        Reference::ZeroHour => Expected {
            label: "Zero Hour 1.04 without the community patch".into(),
            crc: Some(hex(RETAIL_CRC)),
            note: "what players with the community patch turned off have".into(),
        },
        Reference::Generals => Expected {
            label: "Generals 1.08".into(),
            crc: Some(hex(GENERALS_RETAIL_CRC)),
            note: "the unmodified retail game".into(),
        },
    };
    let mut expected = Vec::new();
    let go = scan.go.as_ref();
    let patch_id = setup.patch.or(scan.patch_not_loaded);
    // Generals has no community patch.
    let patch_state = if game == Reference::Generals {
        None
    } else if setup.patch.is_none() {
        Some(if scan.patch_not_loaded.is_some() {
            CulpritKind::PatchDisabled
        } else {
            CulpritKind::PatchMissing
        })
    } else {
        None
    };
    match patch_id {
        _ if game == Reference::Generals => {}
        Some(p) => {
            let mut ex = clean.clone();
            ex.extra_patch = Some(p);
            let v = setup.compute(&ex).crc;
            let note = if standard_ok {
                "computed from your verified original INIZH.big plus your copy of the community patch".to_string()
            } else {
                "computed from your INIZH.big plus the community patch, but your INIZH.big is not the original, so this value may be wrong".to_string()
            };
            expected.push(Expected {
                label: "Zero Hour 1.04 + GeneralsOnline community patch".into(),
                crc: Some(hex(v)),
                note,
            });
        }
        None => expected.push(Expected {
            label: "Zero Hour 1.04 + GeneralsOnline community patch".into(),
            crc: None,
            note: format!(
                "unknown: the patch file {} is missing (GeneralsOnline downloads it when the client starts)",
                go.map(|g| g.patch_path.display().to_string()).unwrap_or_default()
            ),
        }),
    }
    expected.push(retail);
    if let Some(v) = expected_override {
        expected = vec![Expected {
            label: "given reference".into(),
            crc: Some(hex(v)),
            note: "supplied by the caller".into(),
        }];
    }
    let accepted = accepted(&expected);
    let is_ok = |crc: u32| accepted.iter().any(|a| *a == hex(crc));
    let verdict = if accepted.is_empty() {
        Verdict::Unknown
    } else if is_ok(current.crc) {
        Verdict::Match
    } else {
        Verdict::Mismatch
    };

    // ---- differential analysis
    let mut differential = Vec::new();
    let mut culprits = Vec::new();
    let mut item_results: Vec<(usize, u32)> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let c = setup.compute(&it.exclusions).crc;
        item_results.push((i, c));
        differential.push(DiffRow {
            item: it.label.clone(),
            crc_without: hex(c),
            changes_crc: c != current.crc,
            restores_expected: is_ok(c),
        });
    }
    let all_removed = (!items.is_empty()).then(|| setup.compute(&clean).crc);
    let all_fix = all_removed.map(is_ok).unwrap_or(false);
    if verdict != Verdict::Match {
        for &(i, c) in &item_results {
            let it = &items[i];
            if c == current.crc {
                continue;
            }
            culprits.push(describe(it, Some(c), is_ok(c), &current));
        }
    }

    // ---- standard archives modified / corrupt
    for (id, v) in &verification {
        if let Verification::Modified {
            changed,
            added,
            missing,
        } = v
        {
            let s = &setup.sources[*id];
            let in_use = current.files.iter().any(|f| f.winner == *id);
            if !in_use {
                continue;
            }
            let mut detail = Vec::new();
            if !changed.is_empty() {
                detail.push(format!("{} changed ({})", changed.len(), sample(changed)));
            }
            if !added.is_empty() {
                detail.push(format!("{} added ({})", added.len(), sample(added)));
            }
            if !missing.is_empty() {
                detail.push(format!("{} missing ({})", missing.len(), sample(missing)));
            }
            culprits.push(Culprit {
                kind: CulpritKind::ModifiedStandardArchive,
                title: format!("{} is not the original file", s.label),
                what: format!("{} is one of the game's own archives, but its INI files differ from retail: {}.", s.label, detail.join("; ")),
                why: "The checksum is calculated from these INI files, so any edit inside the archive changes it.".into(),
                action: "Repair the game (Steam: Properties > Installed Files > Verify integrity; EA app: Repair) or restore an original copy of this file. The tool does not move it, because the game needs it.".into(),
                fixes_alone: false,
                crc_without: None,
                movable: vec![],
                subject: s.label.clone(),
            });
        }
    }
    for id in setup.source_ids() {
        let s = &setup.sources[id];
        if let Some(err) = &s.error {
            if !(setup.phase_a.contains(&id) || setup.mods.contains(&id) || setup.patch == Some(id))
            {
                continue;
            }
            let critical =
                standard_role(scan, id) == Some(game) || s.kind == SourceKind::CommunityPatch;
            if !critical && verdict == Verdict::Match {
                continue;
            }
            culprits.push(Culprit {
                kind: CulpritKind::CorruptArchive,
                title: format!("{} cannot be read", s.label),
                what: format!("{} is damaged or not a BIG archive ({err}).", s.location.display()),
                why: if critical {
                    "The game silently skips archives it cannot open, so the INI files in it are missing from the checksum.".into()
                } else {
                    "The game silently skips it; this only matters if it was supposed to provide INI files.".into()
                },
                action: if critical {
                    "Repair or re-download the game files (Steam: Verify integrity).".into()
                } else {
                    "Delete or replace the damaged file if you do not need it.".into()
                },
                fixes_alone: false,
                crc_without: None,
                movable: if critical { vec![] } else { vec![s.location.clone()] },
                subject: s.label.clone(),
            });
        }
    }

    // ---- community patch
    if let Some(kind) = patch_state {
        let (title, what, action) = match kind {
            CulpritKind::PatchDisabled if scan.options.disable_patch_arg => (
                "The community patch is disabled by -disableCommunityDataPatch".to_string(),
                "You start the game with -disableCommunityDataPatch, so the GeneralsOnline community INI patch is not loaded.".to_string(),
                "Remove -disableCommunityDataPatch from your shortcut or launch options.".to_string(),
            ),
            CulpritKind::PatchDisabled => (
                "The community patch is turned off".to_string(),
                format!(
                    "GeneralsOnline's settings file ({}) has data_packs.use_community_data_patch = false, so the community INI patch is not loaded.",
                    go.and_then(|g| g.settings_file.as_ref()).map(|p| p.display().to_string()).unwrap_or_default()
                ),
                "Turn the community patch back on in the GeneralsOnline settings (or set use_community_data_patch to true) and restart the game.".to_string(),
            ),
            _ => (
                "The community patch file is missing".to_string(),
                format!(
                    "GeneralsOnline normally loads {} but it is not there.",
                    go.map(|g| g.patch_path.display().to_string()).unwrap_or_default()
                ),
                "Start the GeneralsOnline client once while online so it downloads the patch, then check again.".to_string(),
            ),
        };
        let fixes_alone = scan.patch_not_loaded.map(|p| {
            let mut ex = Exclusions {
                extra_patch: Some(p),
                ..Default::default()
            };
            ex.sources.insert(p);
            is_ok(setup.compute(&ex).crc)
        });
        culprits.insert(
            0,
            Culprit {
                kind,
                title,
                what,
                why: "Almost all GeneralsOnline players use the community patch (it is on by default), and it changes INI files, so without it your checksum differs from theirs.".into(),
                action,
                fixes_alone: fixes_alone.unwrap_or(false),
                crc_without: None,
                movable: vec![],
                subject: crate::inicheck::install::PATCH_FILE.into(),
            },
        );
    }

    // ---- archives sorting before the patch (GO)
    if let Some(p) = setup.patch {
        let mut overriders: BTreeMap<usize, usize> = BTreeMap::new();
        for f in &current.files {
            if f.shadowed.contains(&p)
                && f.winner != p
                && setup.sources[f.winner].kind != SourceKind::LooseFiles
            {
                *overriders.entry(f.winner).or_default() += 1;
            }
        }
        for (id, n) in overriders {
            if verdict == Verdict::Match {
                break;
            }
            let s = &setup.sources[id];
            if standard_role(scan, id).is_some() {
                continue;
            }
            if let Some(c) = culprits
                .iter_mut()
                .find(|c| c.movable.first() == Some(&s.location))
            {
                c.why.push_str(&format!(
                    " Its name sorts before \"{}\", so it also overrides {} of the community patch.",
                    crate::inicheck::install::PATCH_FILE,
                    count(n, "file")
                ));
                continue;
            }
            culprits.push(Culprit {
                kind: CulpritKind::PatchOverridden,
                title: format!("{} overrides the community patch", s.label),
                what: format!("{} is an extra archive whose name sorts before \"{}\".", s.label, crate::inicheck::install::PATCH_FILE),
                why: format!("Archives compete by file name and the alphabetically first one wins, so {} of the community patch are replaced by this archive's versions.", count(n, "file")),
                action: "Move it out of the game folder (or rename it so it sorts after the patch only if you know it is safe).".into(),
                fixes_alone: false,
                crc_without: None,
                movable: vec![s.location.clone()],
                subject: s.label.clone(),
            });
        }
    }

    for (a, b) in &scan.case_duplicates {
        culprits.push(Culprit {
            kind: CulpritKind::CaseDuplicate,
            title: "Two loose files differ only in letter case".into(),
            what: format!(
                "{} and {} have the same name apart from upper/lower case.",
                a.display(),
                b.display()
            ),
            why: "The game treats them as the same file; which one it reads is unpredictable."
                .into(),
            action: "Keep at most one of them (normally neither: loose INI files are mods).".into(),
            fixes_alone: false,
            crc_without: None,
            movable: vec![b.clone()],
            subject: b.display().to_string(),
        });
    }

    if verdict == Verdict::Mismatch && !culprits.iter().any(|c| c.fixes_alone) && all_fix {
        notes.push("No single item explains the difference, but removing all listed items together restores the expected checksum.".into());
    }
    if verdict == Verdict::Mismatch && culprits.is_empty() {
        culprits.push(Culprit {
            kind: CulpritKind::Unexplained,
            title: "No removable cause found".into(),
            what: "Every INI source in your install looks standard, yet the checksum differs.".into(),
            why: "Possible reasons: a different language/edition of the game, a different patch level, a -mod launch option, or a modified original archive that could not be verified.".into(),
            action: "Check your shortcut/launch options for -mod, and repair the game files (Steam: Verify integrity).".into(),
            fixes_alone: false,
            crc_without: None,
            movable: vec![],
            subject: String::new(),
        });
    }
    // fixes first
    culprits.sort_by_key(|c| !c.fixes_alone);

    if !current.empty_steps.is_empty() {
        notes.push(format!(
            "No INI files found for: {} (the real game would refuse to start).",
            current.empty_steps.join(", ")
        ));
    }
    match &scan.generals_root {
        _ if game == Reference::Generals => notes.push(
            "Generals loads .big archives from its own folder only (no second folder).".into(),
        ),
        Some(r) => notes.push(format!("Zero Hour also loads .big archives from the Generals folder ({}) as found in the registry.", r.display())),
        None => notes.push("No Generals install path in the registry; Zero Hour loads no Generals-folder archives.".into()),
    }
    let (checkpoint, steps) = match game {
        Reference::ZeroHour => (RETAIL_CHECKPOINT_CRC, "GameData/Water/Weather"),
        Reference::Generals => (GENERALS_RETAIL_CHECKPOINT_CRC, "GameData/Water"),
    };
    if current.checkpoint_crc == checkpoint {
        notes.push(format!(
            "{steps} checkpoint {} equals the engine's retail constant, so those files are original.",
            hex(current.checkpoint_crc)
        ));
    }
    notes.push("The game's -mod launch option cannot be detected from files; if you use it, run with --mod <path> to include it.".into());

    let summary = match verdict {
        Verdict::Match => format!("Your INI files are clean (checksum {}).", hex(current.crc)),
        Verdict::Mismatch => format!(
            "Your INI files differ from other players' (checksum {}, expected {}).",
            hex(current.crc),
            accepted.first().cloned().unwrap_or_default()
        ),
        Verdict::Unknown => format!(
            "Your INI checksum is {}; the expected value could not be determined.",
            hex(current.crc)
        ),
    };

    Report {
        tool_version: env!("CARGO_PKG_VERSION").into(),
        game_dir: scan.options.game_dir.clone(),
        user_data: scan.user_data.clone(),
        generals_folder: scan.generals_root.clone(),
        patch: go.filter(|g| g.patch_exists).map(|g| PatchInfo {
            file: crate::inicheck::install::PATCH_FILE.into(),
            size: g.patch_size,
            date: g.patch_date.clone(),
            loaded: setup.patch.is_some(),
        }),
        crc: hex(current.crc),
        checkpoint_crc: hex(current.checkpoint_crc),
        expected,
        verdict,
        summary,
        culprits,
        differential,
        all_removed_crc: all_removed.map(hex),
        sources: source_reports(scan, &current, &verification),
        files: file_rows(scan, &current),
        skipped: scan.skipped.clone(),
        notes,
    }
}

/// `1 file`, `3 files`.
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn sample(v: &[String]) -> String {
    let mut s: Vec<&str> = v.iter().take(3).map(|x| x.as_str()).collect();
    if v.len() > 3 {
        s.push("...");
    }
    s.join(", ")
}

fn describe(it: &Item, crc_without: Option<u32>, fixes: bool, current: &Computation) -> Culprit {
    let used = it
        .source
        .map(|id| current.files.iter().filter(|f| f.winner == id).count())
        .unwrap_or(it.loose_count);
    let (title, what, why) = match it.kind {
        CulpritKind::LooseFiles => (
            format!("Loose INI file{}: {}", if it.loose_count == 1 { "" } else { "s" }, it.label.trim_start_matches("loose file ").trim_start_matches("loose folder ")),
            "Loose INI files in the game's Data\\INI folder, usually left over from a mod or a manual edit.".to_string(),
            "The game reads loose files before any .big archive, so these replace the original INI files of the same name.".to_string(),
        ),
        CulpritKind::DuplicateIniZh => (
            format!("Duplicate {}", it.label),
            "A second copy of INIZH.big in a subfolder of the game folder.".to_string(),
            format!("The game loads every .big below its folder and the alphabetically first path wins, so {} come from this copy.", count(used, "INI file")),
        ),
        CulpritKind::GeneralsFolderArchive => (
            format!("Archive in the Generals folder: {}", it.label.trim_start_matches("Generals folder: ")),
            "A .big file in your Generals (not Zero Hour) install folder.".to_string(),
            format!("Zero Hour also loads every .big from the Generals folder; this one adds {} that Zero Hour does not have.", count(used, "INI file")),
        ),
        CulpritKind::ModArgument => (
            format!("-mod archive {}", it.label.trim_start_matches("-mod: ")),
            "An archive loaded through the -mod launch option.".to_string(),
            format!("-mod archives override everything else; {} come from it.", count(used, "INI file")),
        ),
        _ => (
            format!("Extra archive: {}", it.label),
            "An extra .big archive in the game folder (for example a GenPatcher add-on such as control bars or hotkeys, a map pack or a mod).".to_string(),
            format!("Archives load in alphabetical order and the first one wins, so {} {} taken from this archive.", count(used, "INI file"), if used == 1 { "is" } else { "are" }),
        ),
    };
    let action = match it.kind {
        CulpritKind::ModArgument => "Remove the -mod option from your launch options.".to_string(),
        _ => "Move it out of the game folder into a backup. INI Check can do this for you, and you can undo it.".to_string(),
    };
    Culprit {
        kind: it.kind,
        title,
        what,
        why: if fixes {
            format!("{why} Removing it brings the checksum back to the expected value.")
        } else {
            why
        },
        action,
        fixes_alone: fixes,
        crc_without: crc_without.map(hex),
        movable: it.movable.clone(),
        subject: it
            .label
            .trim_start_matches("loose file ")
            .trim_start_matches("loose folder ")
            .trim_start_matches("Generals folder: ")
            .trim_start_matches("-mod: ")
            .to_string(),
    }
}

fn source_reports(
    scan: &Scan,
    current: &Computation,
    verification: &BTreeMap<usize, Verification>,
) -> Vec<SourceReport> {
    let setup = &scan.setup;
    let mut order: Vec<usize> = Vec::new();
    order.extend(setup.loose);
    order.extend(setup.mods.iter().rev());
    order.extend(setup.patch);
    order.extend(setup.phase_a.iter().copied());
    order
        .into_iter()
        .filter(|&id| !setup.sources[id].files.is_empty() || setup.sources[id].error.is_some())
        .map(|id| {
            let s = &setup.sources[id];
            let mut overrides = Vec::new();
            let mut used = 0;
            for f in &current.files {
                if f.winner == id {
                    used += 1;
                    if !f.shadowed.is_empty() {
                        overrides.push(Override {
                            file: f.path.clone(),
                            instead_of: f
                                .shadowed
                                .iter()
                                .map(|&o| setup.sources[o].label.clone())
                                .collect(),
                        });
                    }
                }
            }
            let hidden = current
                .files
                .iter()
                .filter(|f| f.shadowed.contains(&id))
                .count();
            SourceReport {
                id,
                label: s.label.clone(),
                kind: s.kind,
                location: s.location.clone(),
                provides: s.files.len(),
                used,
                overrides,
                hidden,
                error: s.error.clone(),
                verification: verification.get(&id).cloned(),
                load_position: setup.phase_a.iter().position(|&x| x == id).map(|p| p + 1),
            }
        })
        .collect()
}

fn file_rows(scan: &Scan, current: &Computation) -> Vec<FileRow> {
    let setup = &scan.setup;
    current
        .files
        .iter()
        .map(|f| FileRow {
            file: f.path.clone(),
            from: setup.sources[f.winner].label.clone(),
            instead_of: f
                .shadowed
                .iter()
                .map(|&o| setup.sources[o].label.clone())
                .collect(),
            step: f.step.clone(),
        })
        .collect()
}
