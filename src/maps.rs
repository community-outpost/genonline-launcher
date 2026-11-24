//! The maps a player can see: the ones in the user data folder (`Maps\<name>\<name>.map`) and the
//! official ones inside the game's archives (`Maps\<name>\<name>.map` in `MapsZH.big` and the
//! like). Each map has its preview next to it, `<name>.tga`, which [`thumbnail`] shrinks for the
//! lists of the launcher.

use crate::inicheck::big::{self, BigEntry};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The longest side of a thumbnail, in pixels.
pub const THUMBNAIL_SIZE: u32 = 72;
/// A preview larger than this is no preview the game made, and is not read.
const PREVIEW_LIMIT: u64 = 4 << 20;

/// Where a map's preview image is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preview {
    File(PathBuf),
    InArchive { archive: PathBuf, entry: BigEntry },
    None,
}

/// One map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapEntry {
    /// The folder name, as the game shows it.
    pub name: String,
    /// The map as a replay names it: `userdata/maps/<name>` or `maps/<name>`, lower case.
    pub key: String,
    /// Shipped with the game (in an archive) rather than in the user data folder.
    pub official: bool,
    /// The map's folder, for a map of the user data folder.
    pub folder: Option<PathBuf>,
    /// The size of the `.map` file in bytes.
    pub size: u64,
    pub preview: Preview,
}

fn file_size(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
}

/// The maps of `<user data>\Maps`: every folder that holds `<folder>.map`, by name.
pub fn user_maps(user_data: &Path) -> Vec<MapEntry> {
    let Ok(entries) = fs::read_dir(user_data.join("Maps")) else {
        return Vec::new();
    };
    let mut maps: Vec<MapEntry> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            let folder = entry.path();
            let size = file_size(&folder.join(format!("{name}.map")))?;
            let preview = folder.join(format!("{name}.tga"));
            Some(MapEntry {
                key: format!("userdata/maps/{}", name.to_lowercase()),
                official: false,
                size,
                preview: if preview.is_file() {
                    Preview::File(preview)
                } else {
                    Preview::None
                },
                folder: Some(folder),
                name,
            })
        })
        .collect();
    maps.sort_by_key(|map| map.name.to_lowercase());
    maps
}

/// The official maps in the archives directly in the game folder (`MapsZH.big`, `MapsZH.big`'s
/// add-ons): every `Maps\<name>\<name>.map` entry. The first archive by name that has a map wins,
/// like the game.
pub fn official_maps(game_dir: &Path) -> Vec<MapEntry> {
    // The game loads the archives of its folder and every subfolder (Steam's Zero Hour keeps
    // Generals' maps in `ZH_Generals\maps.big`); links are not entered.
    let mut archives = Vec::new();
    let mut folders = vec![game_dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && !crate::junction::is_link(&path) {
                folders.push(path);
            } else if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("big"))
            {
                archives.push(path);
            }
        }
    }
    archives.sort_by_key(|path| {
        path.strip_prefix(game_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .to_lowercase()
    });
    let mut maps = std::collections::BTreeMap::<String, MapEntry>::new();
    for archive in archives {
        let Ok((directory, _)) = big::read_directory(&archive) else {
            continue;
        };
        for (key, entry) in &directory {
            let Some(rest) = key.strip_prefix("maps\\") else {
                continue;
            };
            let Some((folder, file)) = rest.split_once('\\') else {
                continue;
            };
            if file != format!("{folder}.map") || maps.contains_key(folder) {
                continue;
            }
            // The name as written in the archive, not lower case.
            let name = entry.path.split('\\').nth(1).unwrap_or(folder).to_owned();
            let preview = directory
                .get(&format!("maps\\{folder}\\{folder}.tga"))
                .map_or(Preview::None, |entry| Preview::InArchive {
                    archive: archive.clone(),
                    entry: entry.clone(),
                });
            maps.insert(
                folder.to_owned(),
                MapEntry {
                    name,
                    key: format!("maps/{folder}"),
                    official: true,
                    folder: None,
                    size: entry.size,
                    preview,
                },
            );
        }
    }
    let mut maps: Vec<MapEntry> = maps.into_values().collect();
    maps.sort_by_key(|map| map.name.to_lowercase());
    maps
}

/// A small RGBA picture: width, height and the pixels row by row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The preview of a map, shrunk to fit [`THUMBNAIL_SIZE`]; `None` without a readable one.
pub fn thumbnail(preview: &Preview) -> Option<Thumbnail> {
    let bytes = match preview {
        Preview::File(path) => {
            (file_size(path)? <= PREVIEW_LIMIT).then(|| fs::read(path).ok())??
        }
        Preview::InArchive { archive, entry } => {
            (entry.size <= PREVIEW_LIMIT).then(|| big::read_entry(archive, entry).ok())??
        }
        Preview::None => return None,
    };
    thumbnail_of(&bytes)
}

/// Decodes a TGA preview and shrinks it.
pub fn thumbnail_of(tga: &[u8]) -> Option<Thumbnail> {
    let image = image::load_from_memory_with_format(tga, image::ImageFormat::Tga).ok()?;
    // Only ever smaller: a preview that already fits keeps its pixels.
    let small = if image.width() > THUMBNAIL_SIZE || image.height() > THUMBNAIL_SIZE {
        image.thumbnail(THUMBNAIL_SIZE, THUMBNAIL_SIZE)
    } else {
        image
    }
    .to_rgba8();
    Some(Thumbnail {
        width: small.width(),
        height: small.height(),
        rgba: small.into_raw(),
    })
}

/// The map a replay names in its game info, `M=<two digits><path>;` (for example
/// `M=00userdata/maps/tansooo;`), as a [`MapEntry::key`].
pub fn replay_map_key(game_info: &str) -> Option<String> {
    let value = game_info
        .split(';')
        .find_map(|field| field.strip_prefix("M="))?;
    let path = value.get(2..)?.replace('\\', "/").to_lowercase();
    (!path.is_empty()).then_some(path)
}

/// The name a map key shows: its last path part.
pub fn map_name_of_key(key: &str) -> &str {
    key.rsplit('/').next().unwrap_or(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2 x 1 uncompressed 24-bit TGA: blue then red, bottom-up rows (the TGA default).
    fn tga() -> Vec<u8> {
        let mut data = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 1, 0, 24, 0];
        data.extend([255, 0, 0, 0, 0, 255]);
        data
    }

    #[test]
    fn a_tga_preview_becomes_a_small_rgba_thumbnail() {
        let small = thumbnail_of(&tga()).unwrap();
        assert_eq!((small.width, small.height), (2, 1));
        assert_eq!(small.rgba, [0, 0, 255, 255, 255, 0, 0, 255]);
        // A big preview is shrunk to fit, keeping its shape.
        let mut wide = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 128, 0, 24, 0];
        wide.extend(std::iter::repeat_n(7u8, 256 * 128 * 3));
        let small = thumbnail_of(&wide).unwrap();
        assert_eq!(
            (small.width, small.height),
            (THUMBNAIL_SIZE, THUMBNAIL_SIZE / 2)
        );
        assert_eq!(thumbnail_of(b"not an image"), None);
    }

    #[test]
    fn user_maps_are_the_folders_with_their_map_file() {
        let dir = tempfile::tempdir().unwrap();
        let maps = dir.path().join("Maps");
        for (folder, files) in [
            ("Tansooo", &["Tansooo.map", "Tansooo.tga"][..]),
            ("arabia v2", &["arabia v2.map"][..]),
            ("Empty", &["readme.txt"][..]),
        ] {
            fs::create_dir_all(maps.join(folder)).unwrap();
            for file in files {
                let content: &[u8] = if file.ends_with(".tga") {
                    &tga()
                } else {
                    b"map"
                };
                fs::write(maps.join(folder).join(file), content).unwrap();
            }
        }
        let found = user_maps(dir.path());
        let names: Vec<&str> = found.iter().map(|map| map.name.as_str()).collect();
        assert_eq!(
            names,
            ["arabia v2", "Tansooo"],
            "folders without a map are left out"
        );
        assert_eq!(found[1].key, "userdata/maps/tansooo");
        assert!(!found[1].official && found[1].size == 3);
        assert!(matches!(&found[1].preview, Preview::File(path) if path.ends_with("Tansooo.tga")));
        assert_eq!(found[0].preview, Preview::None);
        assert!(thumbnail(&found[1].preview).is_some());
        assert!(user_maps(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn official_maps_come_from_the_archives_and_the_first_archive_wins() {
        let dir = tempfile::tempdir().unwrap();
        let preview = tga();
        fs::write(
            dir.path().join("MapsZH.big"),
            big::build(&[
                ("Maps\\Alpine Assault\\Alpine Assault.map", b"alpine"),
                ("Maps\\Alpine Assault\\Alpine Assault.tga", &preview),
                ("Maps\\Bitter Winter\\Bitter Winter.map", b"winter"),
                ("Maps\\Bitter Winter\\map.str", b"text"),
                ("Data\\INI\\Weapon.ini", b"x"),
            ]),
        )
        .unwrap();
        fs::write(
            dir.path().join("0_override.big"),
            big::build(&[("Maps\\Bitter Winter\\Bitter Winter.map", b"newer winter")]),
        )
        .unwrap();
        // Archives in subfolders count too, like Steam's `ZH_Generals\maps.big`.
        fs::create_dir(dir.path().join("ZH_Generals")).unwrap();
        fs::write(
            dir.path().join("ZH_Generals").join("maps.big"),
            big::build(&[("maps\\Armored Fury\\Armored Fury.map", b"fury")]),
        )
        .unwrap();
        let found = official_maps(dir.path());
        let names: Vec<&str> = found.iter().map(|map| map.name.as_str()).collect();
        assert_eq!(names, ["Alpine Assault", "Armored Fury", "Bitter Winter"]);
        let found: Vec<MapEntry> = found
            .into_iter()
            .filter(|map| map.name != "Armored Fury")
            .collect();
        assert_eq!(found[0].key, "maps/alpine assault");
        assert!(found[0].official);
        let small = thumbnail(&found[0].preview).unwrap();
        assert_eq!((small.width, small.height), (2, 1));
        assert_eq!(
            found[1].size,
            b"newer winter".len() as u64,
            "0_override.big sorts first"
        );
        assert_eq!(found[1].preview, Preview::None);
    }

    /// Lists the real maps (`GO_USER_DATA`, `GO_ZH_DIR`), decodes every preview and finds the map
    /// of every replay; prints the counts.
    #[test]
    #[ignore = "reads the real user data folder and game folder named by GO_USER_DATA and GO_ZH_DIR"]
    fn real_maps_have_thumbnails_and_replays_find_their_map() {
        let var = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        let (user_data, game_dir) = (var("GO_USER_DATA"), var("GO_ZH_DIR"));
        let mut maps = user_maps(&user_data);
        maps.extend(official_maps(&game_dir));
        let previews = maps
            .iter()
            .filter(|map| map.preview != Preview::None)
            .count();
        let decoded = maps
            .iter()
            .filter(|map| thumbnail(&map.preview).is_some())
            .count();
        let keys: std::collections::BTreeSet<&str> =
            maps.iter().map(|map| map.key.as_str()).collect();
        let (mut found, mut missing) = (0, Vec::new());
        for entry in fs::read_dir(user_data.join("Replays")).unwrap().flatten() {
            if let Ok(header) = crate::replays::read_header(&entry.path())
                && let Some(key) = header.map_key()
            {
                if keys.contains(key.as_str()) {
                    found += 1;
                } else {
                    missing.push(key);
                }
            }
        }
        println!(
            "{} maps ({} official), {previews} previews, {decoded} decoded; replay maps found {found}, missing {missing:?}",
            maps.len(),
            maps.iter().filter(|map| map.official).count()
        );
        assert_eq!(decoded, previews, "every preview decodes");
        assert!(found > 0);
    }

    #[test]
    fn a_replay_names_its_map_in_the_game_info() {
        assert_eq!(
            replay_map_key("US=1;M=00userdata/maps/[rank] blossoming valley zh v1;MC=C33D2CF5;")
                .as_deref(),
            Some("userdata/maps/[rank] blossoming valley zh v1")
        );
        assert_eq!(
            replay_map_key("M=06Maps\\Alpine Assault;").as_deref(),
            Some("maps/alpine assault")
        );
        assert_eq!(map_name_of_key("userdata/maps/tansooo"), "tansooo");
        for info in ["", "US=1;", "M=0;", "M=00;"] {
            assert_eq!(replay_map_key(info), None, "{info}");
        }
    }
}
