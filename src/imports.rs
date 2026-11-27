//! Adds replays and maps the player picks or drops onto the Replays and Maps pages: each is
//! checked, then copied into the game's user data folder under a free name. Nothing is ever
//! overwritten, and nothing from a zip file lands outside the map's own folder.

use crate::{
    detect::Game,
    replays::{self, CrcKind},
};
use std::{
    fmt, fs, io,
    io::Read,
    path::{Path, PathBuf},
};

/// A map file larger than this is no map.
const MAP_LIMIT: u64 = 64 << 20;
/// Files of a map folder larger than this are not taken from a zip file.
const ZIP_ENTRY_LIMIT: u64 = 64 << 20;

#[derive(Debug)]
pub enum ImportError {
    /// Not a replay of the game: the header does not read.
    NotAReplay,
    /// No map file, or one that is not a map.
    NotAMap,
    Io(io::Error),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAReplay => write!(f, "not a replay"),
            Self::NotAMap => write!(f, "not a map"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl From<io::Error> for ImportError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<zip::result::ZipError> for ImportError {
    fn from(_: zip::result::ZipError) -> Self {
        Self::NotAMap
    }
}

/// What a dropped or picked file is, by its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Replay,
    Map,
}

pub fn kind_of(path: &Path) -> Option<Kind> {
    if path.is_dir() {
        return Some(Kind::Map);
    }
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match extension.as_str() {
        "rep" => Some(Kind::Replay),
        "map" | "zip" => Some(Kind::Map),
        _ => None,
    }
}

/// `<name>.<extension>` in `folder`, else `<name> (2).<extension>` and on, the first that is free.
fn free_path(folder: &Path, name: &str, extension: Option<&str>) -> PathBuf {
    let file = |number: u32| {
        let stem = if number == 1 {
            name.to_owned()
        } else {
            format!("{name} ({number})")
        };
        folder.join(match extension {
            Some(extension) => format!("{stem}.{extension}"),
            None => stem,
        })
    };
    (1..)
        .map(file)
        .find(|path| !path.exists())
        .unwrap_or_default()
}

/// The game a replay belongs to: Generals when its data is a Generals data set and no Zero Hour
/// one, else Zero Hour.
fn replay_game(header: &replays::ReplayHeader) -> Game {
    let known = |game| {
        [CrcKind::Retail, CrcKind::GenOnline]
            .into_iter()
            .any(|kind| replays::data_set_for(game, kind, header.ini_crc).is_some())
    };
    if known(Game::Generals) && !known(Game::ZeroHour) {
        Game::Generals
    } else {
        Game::ZeroHour
    }
}

/// Copies a replay into the `Replays` folder of its game (`replays_of` gives the folder) under a
/// free name. Returns where it went.
pub fn import_replay(
    source: &Path,
    replays_of: impl Fn(Game) -> PathBuf,
) -> Result<PathBuf, ImportError> {
    let header = replays::read_header(source).map_err(|_| ImportError::NotAReplay)?;
    let folder = replays_of(replay_game(&header));
    fs::create_dir_all(&folder)?;
    let name = source
        .file_stem()
        .ok_or(ImportError::NotAReplay)?
        .to_string_lossy();
    let target = free_path(&folder, &name, Some("rep"));
    fs::copy(source, &target)?;
    Ok(target)
}

/// Whether `data` starts like a map file: plain (`CkMp`) or compressed (`EAR`, `ZL<n>`).
fn is_map_data(data: &[u8]) -> bool {
    data.starts_with(b"CkMp")
        || data.starts_with(b"EAR\0")
        || (data.len() >= 4 && data.starts_with(b"ZL") && data[2].is_ascii_digit() && data[3] == 0)
}

fn is_map_file(path: &Path) -> bool {
    let mut head = [0u8; 4];
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() <= MAP_LIMIT)
        && fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut head))
            .is_ok()
        && is_map_data(&head)
}

/// The files of a map: `(name, bytes)`, where the map's own files are named after the map
/// (`<map>.map`, `<map>.tga`) and the others keep their names (`map.ini`, `map.str`).
struct MapFiles {
    name: String,
    files: Vec<(String, Vec<u8>)>,
}

/// Writes a map into its own folder of `maps_dir` under a free name; the files named after the map
/// take the folder's name, since the game finds a map as `<folder>\<folder>.map`.
fn write_map(maps_dir: &Path, map: MapFiles) -> Result<PathBuf, ImportError> {
    fs::create_dir_all(maps_dir)?;
    let folder = free_path(maps_dir, &map.name, None);
    let new_name = folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let staging = maps_dir.join(format!(".{new_name}.adding"));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let written = map.files.iter().try_for_each(|(file, bytes)| {
        let renamed = match Path::new(file).file_stem() {
            Some(stem) if stem.to_string_lossy().eq_ignore_ascii_case(&map.name) => format!(
                "{new_name}{}",
                Path::new(file)
                    .extension()
                    .map(|extension| format!(".{}", extension.to_string_lossy()))
                    .unwrap_or_default()
            ),
            _ => file.clone(),
        };
        fs::write(staging.join(renamed), bytes)
    });
    if let Err(error) = written.and_then(|()| fs::rename(&staging, &folder)) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error.into());
    }
    Ok(folder)
}

/// The files beside a map file in its folder (no subfolders). `whole_folder` is false for a map
/// file in a shared folder (Downloads): then only the files named after the map come along.
fn map_from_folder(
    folder: &Path,
    map_file: &Path,
    whole_folder: bool,
) -> Result<MapFiles, ImportError> {
    let name = map_file
        .file_stem()
        .ok_or(ImportError::NotAMap)?
        .to_string_lossy()
        .into_owned();
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let file = entry.file_name().to_string_lossy().into_owned();
        let other_map = Path::new(&file)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("map"))
            && entry.path() != map_file;
        let belongs = whole_folder
            || Path::new(&file)
                .file_stem()
                .is_some_and(|stem| stem.to_string_lossy().eq_ignore_ascii_case(&name));
        if !other_map && belongs {
            files.push((file, fs::read(entry.path())?));
        }
    }
    Ok(MapFiles { name, files })
}

/// The one map of a zip file: the folder of its `.map` entry, without subfolders. A name that
/// leaves the archive (`..`, a drive) is skipped; files keep only their own name.
fn map_from_zip(source: &Path) -> Result<MapFiles, ImportError> {
    let mut archive = zip::ZipArchive::new(fs::File::open(source)?)?;
    let names: Vec<PathBuf> = (0..archive.len())
        .filter_map(|index| archive.by_index(index).ok()?.enclosed_name())
        .collect();
    let mut maps = names.iter().filter(|name| {
        name.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("map"))
    });
    let (Some(map), None) = (maps.next(), maps.next()) else {
        return Err(ImportError::NotAMap);
    };
    let folder = map.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = map
        .file_stem()
        .ok_or(ImportError::NotAMap)?
        .to_string_lossy()
        .into_owned();
    let mut files = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let Some(path) = entry.enclosed_name() else {
            continue;
        };
        if !entry.is_file() || path.parent() != Some(folder.as_path()) {
            continue;
        }
        if entry.size() > ZIP_ENTRY_LIMIT {
            return Err(ImportError::NotAMap);
        }
        let mut bytes = Vec::new();
        (&mut entry).take(ZIP_ENTRY_LIMIT).read_to_end(&mut bytes)?;
        let file = path
            .file_name()
            .ok_or(ImportError::NotAMap)?
            .to_string_lossy()
            .into_owned();
        files.push((file, bytes));
    }
    Ok(MapFiles { name, files })
}

/// The map file of a map folder: `<folder>\<folder>.map`, else its only `.map` file (a folder
/// renamed on download or unzip).
fn folder_map_file(folder: &Path) -> Result<PathBuf, ImportError> {
    let name = folder.file_name().ok_or(ImportError::NotAMap)?;
    let named = folder.join(format!("{}.map", name.to_string_lossy()));
    if named.is_file() {
        return Ok(named);
    }
    let mut maps = fs::read_dir(folder)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("map"))
        });
    match (maps.next(), maps.next()) {
        (Some(map), None) => Ok(map),
        _ => Err(ImportError::NotAMap),
    }
}

/// Adds a map: a `.map` file with the files beside it, a map folder (`<folder>\<folder>.map`), or a
/// zip file that holds one map. It goes into its own folder of `maps_dir`. Returns that folder.
pub fn import_map(source: &Path, maps_dir: &Path) -> Result<PathBuf, ImportError> {
    let map = if source.is_dir() {
        let map_file = folder_map_file(source)?;
        if !is_map_file(&map_file) {
            return Err(ImportError::NotAMap);
        }
        map_from_folder(source, &map_file, true)?
    } else if source
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
    {
        map_from_zip(source)?
    } else {
        if !is_map_file(source) {
            return Err(ImportError::NotAMap);
        }
        let folder = source.parent().ok_or(ImportError::NotAMap)?;
        // In the map's own folder (`<map>\<map>.map`) everything there belongs to the map.
        let own_folder =
            folder
                .file_name()
                .zip(source.file_stem())
                .is_some_and(|(folder, stem)| {
                    folder
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&stem.to_string_lossy())
                });
        map_from_folder(folder, source, own_folder)?
    };
    let map_name = format!("{}.map", map.name.to_lowercase());
    let valid = map
        .files
        .iter()
        .any(|(file, bytes)| file.to_lowercase() == map_name && is_map_data(bytes));
    if !valid || map.name.trim().is_empty() {
        return Err(ImportError::NotAMap);
    }
    write_map(maps_dir, map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn a_map_file_comes_with_the_files_beside_it_into_a_free_folder() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join(r"Downloads\Tansooo");
        write(&source.join("Tansooo.map"), b"EAR\0compressed");
        write(&source.join("Tansooo.tga"), b"tga");
        write(&source.join("map.str"), b"str");
        write(&source.join("Other.map"), b"CkMp other");
        let maps = dir.path().join("Maps");
        let first = import_map(&source.join("Tansooo.map"), &maps).unwrap();
        assert_eq!(first, maps.join("Tansooo"));
        let mut files: Vec<String> = fs::read_dir(&first)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(
            files,
            ["Tansooo.map", "Tansooo.tga", "map.str"],
            "another map stays out"
        );
        // The same map again: a numbered folder whose map files carry its name, nothing overwritten.
        let second = import_map(&source, &maps).unwrap();
        assert_eq!(second, maps.join("Tansooo (2)"));
        assert!(
            second.join("Tansooo (2).map").is_file() && second.join("Tansooo (2).tga").is_file()
        );
        assert!(second.join("map.str").is_file());
        assert_eq!(
            fs::read(first.join("Tansooo.map")).unwrap(),
            b"EAR\0compressed"
        );
    }

    /// A map file dropped from a shared folder (Downloads) takes only the files named after it,
    /// never the rest of that folder.
    #[test]
    fn a_loose_map_file_takes_only_the_files_named_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("Downloads");
        write(&downloads.join("Arabia.map"), b"CkMp map");
        write(&downloads.join("arabia.tga"), b"tga");
        write(&downloads.join("map.str"), b"someone else's");
        write(&downloads.join("setup.exe"), b"unrelated");
        let maps = dir.path().join("Maps");
        let folder = import_map(&downloads.join("Arabia.map"), &maps).unwrap();
        let mut files: Vec<String> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(files, ["Arabia.map", "Arabia.tga"]);
    }

    /// A map folder renamed on download or unzip (`Arabia (1)`) with its one map file still adds.
    #[test]
    fn a_map_folder_with_another_name_adds_its_one_map() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("Arabia (1)");
        write(&source.join("Arabia.map"), b"CkMp map");
        write(&source.join("map.ini"), b"ini");
        let maps = dir.path().join("Maps");
        let folder = import_map(&source, &maps).unwrap();
        assert_eq!(folder, maps.join("Arabia"));
        assert!(folder.join("Arabia.map").is_file() && folder.join("map.ini").is_file());
        // Two maps in one folder: which one is meant is unknown.
        write(&source.join("Other.map"), b"CkMp other");
        assert!(matches!(
            import_map(&source, &maps),
            Err(ImportError::NotAMap)
        ));
    }

    #[test]
    fn a_zip_file_gives_its_one_map_and_nothing_outside_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("pack.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [
            ("Arabia/Arabia.map", &b"CkMp map"[..]),
            ("Arabia/Arabia.tga", b"tga"),
            ("Arabia/sub/deep.txt", b"deep"),
            ("readme.txt", b"readme"),
            ("../escape.txt", b"bad"),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        let maps = dir.path().join("Maps");
        let folder = import_map(&zip_path, &maps).unwrap();
        assert_eq!(folder, maps.join("Arabia"));
        let mut files: Vec<String> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(files, ["Arabia.map", "Arabia.tga"]);
        assert!(!dir.path().join("escape.txt").exists());
        assert!(!maps.join(".Arabia.adding").exists());
    }

    #[test]
    fn what_is_not_a_map_or_a_replay_is_refused_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let maps = dir.path().join("Maps");
        write(&dir.path().join(r"x\Fake.map"), b"not a map");
        assert!(matches!(
            import_map(&dir.path().join(r"x\Fake.map"), &maps),
            Err(ImportError::NotAMap)
        ));
        write(&dir.path().join("empty.zip"), b"PK not really");
        assert!(import_map(&dir.path().join("empty.zip"), &maps).is_err());
        assert!(!maps.exists() || fs::read_dir(&maps).unwrap().next().is_none());
        write(&dir.path().join("broken.rep"), b"GENREP but nothing else");
        let replays = dir.path().join("Replays");
        assert!(matches!(
            import_replay(&dir.path().join("broken.rep"), |_| replays.clone()),
            Err(ImportError::NotAReplay)
        ));
        assert!(!replays.exists());
        assert_eq!(kind_of(Path::new("a.REP")), Some(Kind::Replay));
        assert_eq!(kind_of(Path::new("a.zip")), Some(Kind::Map));
        assert_eq!(kind_of(Path::new("a.txt")), None);
    }

    /// A replay header with `ini_crc`.
    fn replay(ini_crc: u32) -> Vec<u8> {
        let mut replay = b"GENREP".to_vec();
        replay.extend([0u8; 22]);
        for text in ["Last Replay", "", "Version 1.04", "Jun 20 2026 23:29:03"] {
            if text.is_empty() {
                replay.extend([0u8; 16]);
                continue;
            }
            replay.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        replay.extend(((1u32 << 16) | 4).to_le_bytes());
        replay.extend(0x48D6_7663u32.to_le_bytes());
        replay.extend(ini_crc.to_le_bytes());
        replay.extend(b"US=1;M=00userdata/maps/tansooo;S=HAlice,0:HBob,1:X:;\0");
        replay
    }

    #[test]
    fn a_replay_goes_to_the_folder_of_its_game_under_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let folder = |game: Game| dir.path().join(game.machine_name()).join("Replays");
        write(&dir.path().join("Last Replay.rep"), &replay(0xFEAA_E3F3));
        write(&folder(Game::ZeroHour).join("Last Replay.rep"), b"existing");
        let added = import_replay(&dir.path().join("Last Replay.rep"), folder).unwrap();
        assert_eq!(added, folder(Game::ZeroHour).join("Last Replay (2).rep"));
        assert_eq!(
            fs::read(folder(Game::ZeroHour).join("Last Replay.rep")).unwrap(),
            b"existing"
        );
        // Generals retail data: the Generals folder.
        write(&dir.path().join("generals.rep"), &replay(0x98FA_8CC7));
        let added = import_replay(&dir.path().join("generals.rep"), folder).unwrap();
        assert_eq!(added, folder(Game::Generals).join("generals.rep"));
    }
}
