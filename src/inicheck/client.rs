//! The INI CRC the new Generals Online clients compute for a set of data packs, which their replays record.
//!
//! It mirrors the client's `BIGFileSystem::loadMods` and `ArchiveFileSystem::getGameFolderArchivePriority`.
//! Loose files win, then the archives of the game folder that are not retail, then the data packs in
//! their listed order, then the retail archives. The packs are mounted after GameData was read.

use std::{collections::BTreeMap, path::Path};

use crate::game::detect::Game;
use crate::inicheck::{
    crc::CrcFlavor,
    engine::{Exclusions, Setup, Source, SourceKind},
    install,
    known_good::Reference,
    paths::base_name,
    scan::{Fallback, load_archive, scan_retail_for, scan_retail_legacy},
};

/// The archives of a retail install that can hold INI files. The client also counts the archives of
/// the game's language, which hold none that the CRC reads.
const ZERO_HOUR_RETAIL: &[&str] = &[
    "audiozh",
    "inizh",
    "mapszh",
    "music",
    "musiczh",
    "shaderszh",
    "speechzh",
    "terrainzh",
    "textureszh",
    "w3dzh",
    "windowzh",
    "genseczh",
    "patchdata",
    "patchini",
    "patchwindow",
    "patchzh",
];
const GENERALS_RETAIL: &[&str] = &[
    "audio",
    "ini",
    "music",
    "patch",
    "patchdata",
    "patchini",
    "patchwindow",
    "speech",
    "terrain",
    "textures",
    "w3d",
    "window",
    "gensec",
    "maps",
    "shaders",
];

impl From<Game> for Reference {
    fn from(game: Game) -> Self {
        match game {
            Game::ZeroHour => Self::ZeroHour,
            Game::Generals => Self::Generals,
        }
    }
}

/// The engine slots the packs before the first archive whose name is greater, so the tiers are named
/// in the client's order.
const GAME_FOLDER: &str = "0";
const GENERALS_FOLDER: &str = "1";
const DATA_PACKS: &str = "2";
const RETAIL: &str = "3";
const RETAIL_GENERALS: &str = "4";

fn tier(game: Reference, source: &Source) -> &'static str {
    let path = source.location.to_string_lossy().to_ascii_lowercase();
    let name = base_name(&path);
    let name = name.strip_suffix(".big").unwrap_or(name);
    // Zero Hour reads the Generals archives from a ZH_Generals folder inside its own.
    let generals = game == Reference::ZeroHour
        && (source.kind == SourceKind::GeneralsFallbackArchive
            || path.contains("zh_generals\\")
            || path.contains("zh_generals/"));
    let retail = if generals || game == Reference::Generals {
        GENERALS_RETAIL
    } else {
        ZERO_HOUR_RETAIL
    };
    match (retail.contains(&name), generals) {
        (true, false) => RETAIL,
        (true, true) => RETAIL_GENERALS,
        (false, false) => GAME_FOLDER,
        (false, true) => GENERALS_FOLDER,
    }
}

/// A retail archive, which `data.exclude` never unmounts.
pub(crate) fn is_retail(game: Reference, source: &Source) -> bool {
    matches!(tier(game, source), RETAIL | RETAIL_GENERALS)
}

/// Ranks the sources as the new clients do, so the name slotting of [`Setup::archive_chain`]
/// follows their tiers: the archives of the game folder that are not retail, then the data packs,
/// then retail. The sort is stable, so the name order stays inside a tier.
pub(crate) fn client_order(setup: &mut Setup) {
    let game = setup.game;
    for source in &mut setup.sources {
        source.base_lower = match source.kind {
            SourceKind::CommunityPatch => DATA_PACKS,
            _ => tier(game, source),
        }
        .to_owned();
    }
    let Setup {
        sources, phase_a, ..
    } = setup;
    phase_a.sort_by(|a, b| sources[*a].base_lower.cmp(&sources[*b].base_lower));
}

/// The INI files of a game folder, read once for the CRCs of any number of pack sets.
pub struct GameFiles {
    /// In the order of retail and the legacy client.
    retail: Setup,
    /// In the order of the new clients.
    client: Setup,
}

impl GameFiles {
    /// `None` when the folder holds no INI files of the game.
    pub fn read(game: Reference, game_dir: &Path) -> Option<Self> {
        let retail = scan_retail_legacy(game, game_dir).setup;
        if retail.contributing_sources().is_empty() {
            return None;
        }
        // The new clients skip map archives and take ZH_Generals only when it holds the whole Generals data.
        let client = scan_retail_for(game, game_dir, Fallback::None).setup;
        Some(Self { retail, client })
    }

    /// Whether the folder holds INI files that are not in its retail archives.
    pub fn has_mods(&self) -> bool {
        self.client
            .contributing_sources()
            .into_iter()
            .map(|id| &self.client.sources[id])
            .any(|source| {
                source.kind == SourceKind::LooseFiles
                    || ![RETAIL, RETAIL_GENERALS].contains(&source.base_lower.as_str())
            })
    }

    /// The INI files of a data pack archive, or `None` when it cannot be read.
    pub fn pack(&self, path: &Path) -> Option<Source> {
        let label = path.display().to_string();
        let pack = load_archive(self.client.game, SourceKind::CommunityPatch, path, label);
        pack.error.is_none().then_some(pack)
    }

    /// What a new client computes with `packs` as its `data.include`, the first one winning.
    pub fn client_crc(&self, packs: &[&Source]) -> u32 {
        let mut files = BTreeMap::new();
        for pack in packs.iter().rev() {
            files.extend(pack.files.clone());
        }
        let merged = packs.first().map(|first| Source {
            files,
            base_lower: DATA_PACKS.to_owned(),
            ..(*first).clone()
        });
        crc(&self.client, merged, CrcFlavor::GenOnline)
    }

    /// What a TheSuperHackers build computes with `patch` as its `-mod`, which retail byte swaps
    /// and puts ahead of every archive after GameData.
    pub fn retail_mod_crc(&self, patch: Option<&Source>) -> u32 {
        let mut setup = self.retail.clone();
        if let Some(patch) = patch {
            setup.mods.push(setup.sources.len());
            setup.sources.push(patch.clone());
        }
        setup
            .compute_with(&Exclusions::default(), CrcFlavor::Retail)
            .crc
    }

    /// What retail and the legacy client compute, which swap the bytes and know no baseline pack.
    pub fn retail_crc(&self, patch: Option<&Source>) -> u32 {
        let patch = patch.map(|patch| Source {
            base_lower: install::PATCH_FILE.to_ascii_lowercase(),
            ..patch.clone()
        });
        crc(&self.retail, patch, CrcFlavor::Retail)
    }
}

fn crc(files: &Setup, patch: Option<Source>, flavor: CrcFlavor) -> u32 {
    let mut setup = files.clone();
    if let Some(patch) = patch {
        setup.patch = Some(setup.sources.len());
        setup.sources.push(patch);
    }
    setup.compute_with(&Exclusions::default(), flavor).crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inicheck::{
        big,
        crc::{BlockCrc, add_ini_file},
    };
    use std::fs;

    fn write(path: &Path, files: &[(&str, &[u8])]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, big::build(files)).unwrap();
    }

    /// The CRC of the files in the order the game reads them.
    fn expected(flavor: CrcFlavor, files: &[&[u8]]) -> u32 {
        let mut crc = BlockCrc::with_flavor(flavor);
        for file in files {
            add_ini_file(&mut crc, file);
        }
        crc.value()
    }

    const GAME_DATA: &str = "Data\\INI\\GameData.ini";
    const COLORS: &str = "Data\\INI\\Multiplayer\\Colors.ini";
    const WEAPON: &str = "Data\\INI\\Weapon.ini";
    const ARMOR: &str = "Data\\INI\\Armor.ini";

    /// A publish refuses a folder with mods: retail archives alone are none, an extra archive or a
    /// loose INI file is one, and a map archive is left to its map.
    #[test]
    fn has_mods_counts_only_what_the_client_tiers_rank_above_retail() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        write(
            &game.join("INIZH.big"),
            &[(GAME_DATA, b"retail game data"), (WEAPON, b"retail weapon")],
        );
        write(
            &game.join("Maps").join("Mine").join("map.big"),
            &[(WEAPON, b"map weapon")],
        );
        assert!(
            !GameFiles::read(Reference::ZeroHour, &game)
                .unwrap()
                .has_mods()
        );
        write(&game.join("zMod.big"), &[(WEAPON, b"mod weapon")]);
        assert!(
            GameFiles::read(Reference::ZeroHour, &game)
                .unwrap()
                .has_mods()
        );
        std::fs::remove_file(game.join("zMod.big")).unwrap();
        let loose = game.join("Data").join("INI").join("Armor.ini");
        std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
        std::fs::write(&loose, b"loose armor").unwrap();
        assert!(
            GameFiles::read(Reference::ZeroHour, &game)
                .unwrap()
                .has_mods()
        );
    }

    #[test]
    fn packs_rank_between_the_mods_of_the_game_folder_and_retail_and_miss_gamedata() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        write(
            &game.join("INIZH.big"),
            &[
                (GAME_DATA, b"retail game data"),
                (WEAPON, b"retail weapon"),
                (ARMOR, b"retail armor"),
            ],
        );
        // Sorts after INIZH.big, so retail and the legacy client never read it.
        write(&game.join("zMod.big"), &[(ARMOR, b"mod armor")]);
        let base = dir.path().join("base.gpk");
        write(&base, &[(COLORS, b"colors"), (WEAPON, b"base weapon")]);
        let patch = dir.path().join("patch.gpk");
        write(
            &patch,
            &[
                (GAME_DATA, b"patch game data"),
                (WEAPON, b"patch weapon"),
                (ARMOR, b"patch armor"),
            ],
        );
        let files = GameFiles::read(Reference::ZeroHour, &game).unwrap();
        let (base, patch) = (files.pack(&base).unwrap(), files.pack(&patch).unwrap());
        let new = CrcFlavor::GenOnline;
        assert_eq!(
            files.client_crc(&[&base, &patch]),
            expected(
                new,
                &[b"retail game data", b"colors", b"base weapon", b"mod armor"]
            )
        );
        assert_eq!(
            files.client_crc(&[&patch, &base]),
            expected(
                new,
                &[
                    b"retail game data",
                    b"colors",
                    b"patch weapon",
                    b"mod armor"
                ]
            )
        );
        assert_eq!(
            files.client_crc(&[]),
            expected(new, &[b"retail game data", b"retail weapon", b"mod armor"])
        );
        assert_eq!(
            files.retail_crc(Some(&patch)),
            expected(
                CrcFlavor::Retail,
                &[b"retail game data", b"patch weapon", b"patch armor"]
            )
        );
    }

    #[test]
    fn a_folder_without_ini_files_and_a_broken_pack_give_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(GameFiles::read(Reference::ZeroHour, dir.path()).is_none());
        write(&dir.path().join("INIZH.big"), &[(GAME_DATA, b"x")]);
        let files = GameFiles::read(Reference::ZeroHour, dir.path()).unwrap();
        let broken = dir.path().join("broken.gpk");
        fs::write(&broken, b"BIGF").unwrap();
        assert!(files.pack(&broken).is_none());
    }

    /// Reads the packs and the retail folder of this machine and prints the CRC of each pack set.
    #[test]
    #[ignore = "reads GENONLINE_ZH_DIR and GENONLINE_PACK_SETS (name=pack,pack;...)"]
    fn the_crcs_of_real_packs() {
        let var = |name: &str| std::env::var(name).expect(name);
        let files =
            GameFiles::read(Reference::ZeroHour, Path::new(&var("GENONLINE_ZH_DIR"))).unwrap();
        for set in var("GENONLINE_PACK_SETS").split(';') {
            let (name, paths) = set.split_once('=').unwrap();
            let packs: Vec<Source> = paths
                .split(',')
                .filter(|path| !path.is_empty())
                .map(|path| files.pack(Path::new(path)).expect(path))
                .collect();
            println!(
                "{name}: new client {:08X}, retail {:08X}",
                files.client_crc(&packs.iter().collect::<Vec<_>>()),
                files.retail_crc(packs.last())
            );
        }
    }
}
