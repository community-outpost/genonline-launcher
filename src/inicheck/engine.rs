//! The engine's load order, mirrored by a virtual file system and an ordered INI load sequence.
//!
//! Phase A, `Win32BIGFileSystem::init`, reads every `*.big` below the game folder recursively in case-insensitive path order and appends each archive's files to the per-file list, so the alphabetically first archive wins.
//! Zero Hour then appends the `*.big` files of the Generals install as a fallback.
//! GeneralsOnline, which follows TheSuperHackers code, skips any `...\Data\INI\INIZH.big`.
//!
//! The GeneralsOnline Zero Hour rules and retail Generals 1.08 ([`Setup::game`]) differ in load order, because Generals has no Weather steps and the scanner gives it no fallback folder and no skip.
//! `Data\INI\Default\GameData` and `Data\INI\GameData` are both included in the checksum.
//! Phase B, `ArchiveFileSystem::loadMods`, inserts the GeneralsOnline community patch by archive base name, where the alphabetically first base name wins, and then inserts `-mod` BIG and folder archives in front, so they win.
//! Loose files on disk under the game folder beat every archive, because `FileSystem::openFile` tries `TheLocalFileSystem` first.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;

use crate::inicheck::crc::{BlockCrc, CrcFlavor, add_ini_file};
use crate::inicheck::known_good::Reference;
use crate::inicheck::paths::normalize_key;

/// The unmodified retail Zero Hour 1.04 INI checksum.
pub const RETAIL_CRC: u32 = 0xFEAA_E3F3;

/// The engine's retail-compatibility checkpoint after GameData, Water and Weather, as checked in GameEngine.cpp.
pub const RETAIL_CHECKPOINT_CRC: u32 = 0xA1E7_F8E6;

/// The unmodified retail Generals 1.08 INI checksum, in Generals' load order.
pub const GENERALS_RETAIL_CRC: u32 = 0x98FA_8CC7;

/// Generals' retail-compatibility checkpoint after GameData and Water, since Generals has no Weather step.
pub const GENERALS_RETAIL_CHECKPOINT_CRC: u32 = 0x2E87_6341;

pub const STANDARD_INI_ARCHIVE: &str = "INIZH.big";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// A `.big` found (recursively) in the game folder.
    GameArchive,
    /// A `.big` from the Generals install folder (Zero Hour only).
    GeneralsFallbackArchive,
    /// GeneralsOnline community patch from the user data folder.
    CommunityPatch,
    /// Archive passed with the `-mod` command-line option.
    ModArchive,
    /// Loose files on disk under `<game>\Data\INI`.
    LooseFiles,
}

#[derive(Debug, Clone)]
pub struct FileData {
    /// Display path (original case).
    pub path: String,
    pub bytes: Arc<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct Source {
    pub kind: SourceKind,
    /// Absolute location on disk, which is the archive file or the root folder for loose files.
    pub location: PathBuf,
    /// Short label, e.g. `INIZH.big`, `ZH_Generals\INI.big`.
    pub label: String,
    /// Lower-case base file name used by the community patch slotting.
    pub base_lower: String,
    /// CRC-relevant files (`data\ini\...`), keyed by lower-case path.
    pub files: BTreeMap<String, FileData>,
    /// Total number of entries in the archive (all types).
    pub total_entries: usize,
    pub size: u64,
    /// Set when the archive could not be parsed, and the engine skips it.
    pub error: Option<String>,
}

impl Source {
    pub fn is_archive(&self) -> bool {
        self.kind != SourceKind::LooseFiles
    }
}

/// Everything the engine would see, in engine order.
#[derive(Debug, Clone)]
pub struct Setup {
    /// Index of every source, and the phase A order is in `phase_a`.
    pub sources: Vec<Source>,
    pub phase_a: Vec<usize>,
    pub patch: Option<usize>,
    /// `-mod` archives in load order (each one is inserted in front).
    pub mods: Vec<usize>,
    pub loose: Option<usize>,
    pub game: Reference,
    pub data_exclude: DataExclude,
}

/// What `data.exclude` hides from `loadMods` on, so GameData still reads it.
#[derive(Debug, Clone, Default)]
pub struct DataExclude {
    /// Archives of the game folders that are not retail, which `applyDataExcludes` unmounts.
    pub sources: BTreeSet<usize>,
    /// Keys of loose files, which `isLooseFileExcluded` hides.
    pub loose: BTreeSet<String>,
}

/// Things to leave out when recomputing (differential analysis).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Exclusions {
    pub sources: BTreeSet<usize>,
    pub loose_files: BTreeSet<String>,
    /// Pretend the community patch is present even if excluded elsewhere.
    pub extra_patch: Option<usize>,
}

impl Exclusions {
    pub fn source(id: usize) -> Self {
        let mut e = Self::default();
        e.sources.insert(id);
        e
    }
}

/// Each pair holds the `loadFileDirectory` calls that feed `xferCRC`, as in GeneralsMD/Code/GameEngine/Source/Common/GameEngine.cpp.
const ZH_ORDER: &[(&str, &str)] = &[
    ("Data\\INI\\Default\\GameData", "Data\\INI\\GameData"),
    ("Data\\INI\\Default\\Water", ""),
    ("Data\\INI\\Water", ""),
    ("Data\\INI\\Default\\Weather", ""),
    ("Data\\INI\\Weather", ""),
    ("Data\\INI\\Default\\Science", "Data\\INI\\Science"),
    ("Data\\INI\\Default\\Multiplayer", "Data\\INI\\Multiplayer"),
    ("Data\\INI\\Default\\Terrain", "Data\\INI\\Terrain"),
    ("Data\\INI\\Default\\Roads", "Data\\INI\\Roads"),
    ("", "Data\\INI\\Rank"),
    (
        "Data\\INI\\Default\\PlayerTemplate",
        "Data\\INI\\PlayerTemplate",
    ),
    ("Data\\INI\\Default\\FXList", "Data\\INI\\FXList"),
    ("", "Data\\INI\\Weapon"),
    (
        "Data\\INI\\Default\\ObjectCreationList",
        "Data\\INI\\ObjectCreationList",
    ),
    ("", "Data\\INI\\Locomotor"),
    (
        "Data\\INI\\Default\\SpecialPower",
        "Data\\INI\\SpecialPower",
    ),
    ("", "Data\\INI\\DamageFX"),
    ("", "Data\\INI\\Armor"),
    ("Data\\INI\\Default\\Object", "Data\\INI\\Object"),
    ("Data\\INI\\Default\\Upgrade", "Data\\INI\\Upgrade"),
    ("Data\\INI\\Default\\AIData", "Data\\INI\\AIData"),
    ("Data\\INI\\Default\\Crate", "Data\\INI\\Crate"),
];

/// Returns Zero Hour's `loadFileDirectory` names and the index after which the retail checkpoint is taken.
pub fn load_order() -> (Vec<&'static str>, usize) {
    load_order_for(Reference::ZeroHour)
}

/// Generals is Zero Hour without the two Weather steps, since Generals GameEngine.cpp has no Weather subsystem, and its checkpoint follows Water.
pub fn load_order_for(game: Reference) -> (Vec<&'static str>, usize) {
    let generals = game == Reference::Generals;
    let mut out = Vec::new();
    let mut checkpoint = 0;
    for (i, (a, b)) in ZH_ORDER.iter().enumerate() {
        if generals && (i == 3 || i == 4) {
            continue;
        }
        for p in [a, b] {
            if !p.is_empty() {
                out.push(*p);
            }
        }
        // The checkpoint is taken after GameData, Water and (Zero Hour) Weather.
        if i == if generals { 2 } else { 4 } {
            checkpoint = out.len();
        }
    }
    (out, checkpoint)
}

pub fn is_crc_relevant(key: &str) -> bool {
    is_crc_relevant_for(Reference::ZeroHour, key)
}

pub fn is_crc_relevant_for(game: Reference, key: &str) -> bool {
    let (order, _) = load_order_for(game);
    order.iter().any(|d| {
        let d = normalize_key(d);
        key == format!("{d}.ini") || (key.starts_with(&format!("{d}\\")) && key.ends_with(".ini"))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// GameData, read before `loadMods`, when the community patch and `-mod` archives are not visible yet.
    BeforeMods,
    AfterMods,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoadedFile {
    pub key: String,
    pub path: String,
    pub winner: usize,
    /// Other sources that also contain this file, in priority order (losers).
    pub shadowed: Vec<usize>,
    pub phase: Phase,
    /// CRC directory step this file was read in.
    pub step: String,
}

#[derive(Debug, Clone)]
pub struct Computation {
    pub crc: u32,
    pub checkpoint_crc: u32,
    pub files: Vec<LoadedFile>,
    /// Steps that found no file, which would make the real game abort.
    pub empty_steps: Vec<String>,
}

impl Setup {
    fn has(&self, id: usize, key: &str, ex: &Exclusions) -> bool {
        if ex.sources.contains(&id) && ex.extra_patch != Some(id) {
            return false;
        }
        let s = &self.sources[id];
        if s.kind == SourceKind::LooseFiles && ex.loose_files.contains(key) {
            return false;
        }
        s.error.is_none() && s.files.contains_key(key)
    }

    fn hidden(&self, id: usize, key: &str, phase: Phase) -> bool {
        phase == Phase::AfterMods
            && (self.data_exclude.sources.contains(&id)
                || (self.sources[id].kind == SourceKind::LooseFiles
                    && self.data_exclude.loose.contains(key)))
    }

    fn patch_id(&self, ex: &Exclusions) -> Option<usize> {
        ex.extra_patch.or(self.patch)
    }

    /// Archive priority list for `key` (first = used), without loose files.
    pub fn archive_chain(&self, key: &str, phase: Phase, ex: &Exclusions) -> Vec<usize> {
        let mut list: Vec<usize> = self
            .phase_a
            .iter()
            .copied()
            .filter(|&id| self.has(id, key, ex) && !self.hidden(id, key, phase))
            .collect();
        if phase == Phase::AfterMods {
            if let Some(p) = self.patch_id(ex)
                && self.has(p, key, ex)
            {
                let base = &self.sources[p].base_lower;
                // The patch is inserted before the first archive whose base name is greater, as `sortedByName` in ArchiveFileSystem.cpp:170-178 does.
                let pos = list
                    .iter()
                    .position(|&i| self.sources[i].base_lower.as_str() > base.as_str())
                    .unwrap_or(list.len());
                list.insert(pos, p);
            }
            for &m in &self.mods {
                if self.has(m, key, ex) {
                    list.insert(0, m);
                }
            }
        }
        list
    }

    /// Full priority chain including loose files (loose first).
    pub fn chain(&self, key: &str, phase: Phase, ex: &Exclusions) -> Vec<usize> {
        let mut c = Vec::new();
        if let Some(l) = self.loose
            && self.has(l, key, ex)
            && !self.hidden(l, key, phase)
        {
            c.push(l);
        }
        c.extend(self.archive_chain(key, phase, ex));
        c
    }

    fn visible_keys(&self, phase: Phase, ex: &Exclusions) -> BTreeSet<&str> {
        let mut ids: Vec<usize> = self.phase_a.clone();
        if phase == Phase::AfterMods {
            ids.extend(self.patch_id(ex));
            ids.extend(self.mods.iter().copied());
        }
        ids.extend(self.loose);
        let mut keys = BTreeSet::new();
        for id in ids {
            let s = &self.sources[id];
            if s.error.is_some() || (ex.sources.contains(&id) && ex.extra_patch != Some(id)) {
                continue;
            }
            for k in s.files.keys() {
                if (s.kind == SourceKind::LooseFiles && ex.loose_files.contains(k))
                    || self.hidden(id, k, phase)
                {
                    continue;
                }
                keys.insert(k.as_str());
            }
        }
        keys
    }

    /// Runs the checksummed INI load sequence with the retail `XferCRC`, which the legacy client also uses.
    pub fn compute(&self, ex: &Exclusions) -> Computation {
        self.compute_with(ex, CrcFlavor::Retail)
    }

    pub fn compute_with(&self, ex: &Exclusions, flavor: CrcFlavor) -> Computation {
        let (order, checkpoint_at) = load_order_for(self.game);
        let mut crc = BlockCrc::with_flavor(flavor);
        let mut checkpoint_crc = 0;
        let mut files = Vec::new();
        let mut empty_steps = Vec::new();
        let keys_a = self.visible_keys(Phase::BeforeMods, ex);
        let keys_b = self.visible_keys(Phase::AfterMods, ex);
        for (i, step) in order.iter().enumerate() {
            if i == checkpoint_at {
                checkpoint_crc = crc.value();
            }
            // GameData, the first path pair, is read before `loadMods`.
            let phase = if i < 2 {
                Phase::BeforeMods
            } else {
                Phase::AfterMods
            };
            let keys = if phase == Phase::BeforeMods {
                &keys_a
            } else {
                &keys_b
            };
            let dir = normalize_key(step);
            let read = |key: &str, files: &mut Vec<LoadedFile>, crc: &mut BlockCrc| -> bool {
                let chain = self.chain(key, phase, ex);
                let Some((&winner, rest)) = chain.split_first() else {
                    return false;
                };
                let data = &self.sources[winner].files[key];
                add_ini_file(crc, &data.bytes);
                files.push(LoadedFile {
                    key: key.to_string(),
                    path: data.path.clone(),
                    winner,
                    shadowed: rest.to_vec(),
                    phase,
                    step: step.to_string(),
                });
                true
            };
            // `INI::loadFileDirectory` reads `<dir>.ini` first, then the directory.
            let mut found = read(&format!("{dir}.ini"), &mut files, &mut crc);
            let prefix = format!("{dir}\\");
            let under: Vec<&str> = keys
                .range::<str, _>((
                    std::ops::Bound::Included(prefix.as_str()),
                    std::ops::Bound::Unbounded,
                ))
                .take_while(|k| k.starts_with(&prefix))
                .copied()
                .filter(|k| k.ends_with(".ini"))
                .collect();
            // `INI::loadDirectory` reads top-level files first, then subdirectories.
            for nested in [false, true] {
                for k in &under {
                    if k[prefix.len()..].contains('\\') == nested {
                        found |= read(k, &mut files, &mut crc);
                    }
                }
            }
            if !found {
                empty_steps.push(step.to_string());
            }
        }
        if checkpoint_at >= order.len() {
            checkpoint_crc = crc.value();
        }
        Computation {
            crc: crc.value(),
            checkpoint_crc,
            files,
            empty_steps,
        }
    }

    pub fn source_ids(&self) -> impl Iterator<Item = usize> + '_ {
        0..self.sources.len()
    }

    pub fn contributing_sources(&self) -> Vec<usize> {
        self.source_ids()
            .filter(|&i| !self.sources[i].files.is_empty() && self.sources[i].error.is_none())
            .collect()
    }
}

/// Creates an in-memory source for tests and the scanner.
pub fn memory_source(kind: SourceKind, label: &str, files: &[(&str, &[u8])]) -> Source {
    let mut map = BTreeMap::new();
    for (p, d) in files {
        let path = p.replace('/', "\\");
        map.insert(
            normalize_key(&path),
            FileData {
                path,
                bytes: Arc::new(d.to_vec()),
            },
        );
    }
    Source {
        kind,
        location: PathBuf::from(label),
        label: label.to_string(),
        base_lower: crate::inicheck::paths::base_name(label).to_ascii_lowercase(),
        total_entries: map.len(),
        files: map,
        size: 0,
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(a: Vec<Source>) -> Setup {
        let n = a.len();
        Setup {
            sources: a,
            phase_a: (0..n).collect(),
            patch: None,
            mods: vec![],
            loose: None,
            game: Reference::ZeroHour,
            data_exclude: DataExclude::default(),
        }
    }

    #[test]
    fn load_order_shape() {
        let (zh, zc) = load_order();
        assert_eq!(zh[zc], "Data\\INI\\Default\\Science");
        assert!(zh.iter().any(|s| s.contains("Weather")));
        assert_eq!(load_order_for(Reference::ZeroHour), (zh.clone(), zc));
        let (g, gc) = load_order_for(Reference::Generals);
        assert_eq!(g[gc], "Data\\INI\\Default\\Science");
        assert_eq!(g[gc - 1], "Data\\INI\\Water");
        assert!(!g.iter().any(|s| s.contains("Weather")));
        let without: Vec<&str> = zh.into_iter().filter(|s| !s.contains("Weather")).collect();
        assert_eq!(g, without);
    }

    #[test]
    fn relevance_filter() {
        assert!(is_crc_relevant("data\\ini\\gamedata.ini"));
        assert!(is_crc_relevant("data\\ini\\object\\sub\\x.ini"));
        assert!(is_crc_relevant("data\\ini\\weather.ini"));
        assert!(!is_crc_relevant("data\\ini\\mappedimages\\x.ini"));
        assert!(!is_crc_relevant("data\\ini\\commandmap.ini"));
        assert!(!is_crc_relevant("data\\ini\\object\\x.txt"));
        let zh = Reference::ZeroHour;
        let generals = Reference::Generals;
        assert!(is_crc_relevant_for(zh, "data\\ini\\default\\weather.ini"));
        assert!(!is_crc_relevant_for(generals, "data\\ini\\weather.ini"));
        assert!(!is_crc_relevant_for(
            generals,
            "data\\ini\\default\\weather.ini"
        ));
        assert!(is_crc_relevant_for(generals, "data\\ini\\water.ini"));
        assert!(is_crc_relevant_for(
            generals,
            "data\\ini\\object\\sub\\x.ini"
        ));
    }

    #[test]
    fn first_archive_wins_in_phase_a() {
        let s = setup(vec![
            memory_source(
                SourceKind::GameArchive,
                "a.big",
                &[("Data\\INI\\Armor.ini", b"A")],
            ),
            memory_source(
                SourceKind::GameArchive,
                "z.big",
                &[("Data\\INI\\Armor.ini", b"Z")],
            ),
        ]);
        let c = s.compute(&Exclusions::default());
        let f = c
            .files
            .iter()
            .find(|f| f.key == "data\\ini\\armor.ini")
            .unwrap();
        assert_eq!(f.winner, 0);
        assert_eq!(f.shadowed, vec![1]);
    }

    #[test]
    fn loose_beats_archives_and_mod_beats_patch() {
        let mut sources = vec![
            memory_source(
                SourceKind::GameArchive,
                "INIZH.big",
                &[
                    ("Data\\INI\\Armor.ini", b"base"),
                    ("Data\\INI\\Weapon.ini", b"base"),
                ],
            ),
            memory_source(
                SourceKind::GameArchive,
                "!early.big",
                &[("Data\\INI\\Weapon.ini", b"early")],
            ),
            memory_source(
                SourceKind::CommunityPatch,
                "500_900_CommunityPatch_CoreINI.big",
                &[
                    ("Data\\INI\\Armor.ini", b"patch"),
                    ("Data\\INI\\Weapon.ini", b"patch"),
                ],
            ),
            memory_source(
                SourceKind::ModArchive,
                "mod.big",
                &[("Data\\INI\\Armor.ini", b"mod")],
            ),
            memory_source(
                SourceKind::LooseFiles,
                "loose",
                &[("Data\\INI\\Weapon.ini", b"loose")],
            ),
        ];
        sources[1].base_lower = "!early.big".into();
        let s = Setup {
            sources,
            phase_a: vec![1, 0],
            patch: Some(2),
            mods: vec![3],
            loose: Some(4),
            game: Reference::ZeroHour,
            data_exclude: DataExclude::default(),
        };
        let ex = Exclusions::default();
        assert_eq!(
            s.chain("data\\ini\\armor.ini", Phase::AfterMods, &ex),
            vec![3, 2, 0]
        );
        // `!early.big` sorts before the patch, so it keeps priority, and loose files win overall.
        assert_eq!(
            s.chain("data\\ini\\weapon.ini", Phase::AfterMods, &ex),
            vec![4, 1, 2, 0]
        );
        let mut ex = Exclusions::default();
        ex.loose_files.insert("data\\ini\\weapon.ini".into());
        assert_eq!(
            s.chain("data\\ini\\weapon.ini", Phase::AfterMods, &ex),
            vec![1, 2, 0]
        );
        // GameData lookups never see the patch or mods.
        assert_eq!(
            s.chain(
                "data\\ini\\armor.ini",
                Phase::BeforeMods,
                &Exclusions::default()
            ),
            vec![0]
        );
    }

    #[test]
    fn patch_does_not_affect_gamedata() {
        let base = memory_source(
            SourceKind::GameArchive,
            "INIZH.big",
            &[("Data\\INI\\GameData.ini", b"G=1\n")],
        );
        let patch = memory_source(
            SourceKind::CommunityPatch,
            "500_900_CommunityPatch_CoreINI.big",
            &[("Data\\INI\\GameData.ini", b"G=2\n")],
        );
        let without = setup(vec![base.clone()])
            .compute(&Exclusions::default())
            .crc;
        let s = Setup {
            sources: vec![base, patch],
            phase_a: vec![0],
            patch: Some(1),
            mods: vec![],
            loose: None,
            game: Reference::ZeroHour,
            data_exclude: DataExclude::default(),
        };
        assert_eq!(s.compute(&Exclusions::default()).crc, without);
    }

    #[test]
    fn directory_order_top_level_then_nested() {
        let s = setup(vec![memory_source(
            SourceKind::GameArchive,
            "INI.big",
            &[
                ("Data\\INI\\Object\\b\\z.ini", b"3"),
                ("Data\\INI\\Object\\c.ini", b"2"),
                ("Data\\INI\\Object.ini", b"1"),
                ("Data\\INI\\Object\\A.ini", b"1b"),
            ],
        )]);
        let c = s.compute(&Exclusions::default());
        let order: Vec<&str> = c
            .files
            .iter()
            .filter(|f| f.step == "Data\\INI\\Object")
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(
            order,
            vec![
                "data\\ini\\object.ini",
                "data\\ini\\object\\a.ini",
                "data\\ini\\object\\c.ini",
                "data\\ini\\object\\b\\z.ini"
            ]
        );
    }
}
