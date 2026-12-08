//! The maps a player can see are the ones in the user data folder (`Maps\<name>\<name>.map`) and the official ones inside the game's archives (`Maps\<name>\<name>.map` in `MapsZH.big` and the like).
//! Each map has its preview next to it, `<name>.tga`, which [`thumbnail`] shrinks for the lists of the launcher.

use crate::inicheck::big::{self, BigEntry};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

/// The longest side of a thumbnail, in pixels.
pub const THUMBNAIL_SIZE: u32 = 72;
/// A preview larger than this is not one the game made, so it is not read.
const PREVIEW_LIMIT: u64 = 4 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preview {
    File(PathBuf),
    InArchive { archive: PathBuf, entry: BigEntry },
    None,
}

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
    /// What the client's `mapcache.json` says of the map, `None` when it does not list it.
    pub cache: Option<CacheFacts>,
}

impl MapEntry {
    /// Mirrors the multiplayer flag that `populateMapListbox` in `MapUtil.cpp` uses, so a player's map that the cache does not list yet is still shown.
    pub fn selectable(&self) -> bool {
        self.cache.map_or(!self.official, |cache| cache.multiplayer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheFacts {
    /// `isMultiplayer`: the map is in the skirmish and multiplayer lists.
    pub multiplayer: bool,
    /// `numPlayers`: its start positions.
    pub players: u32,
}

/// Keys the entries by the lower-case folder name of their map, and the game writes each map path as a key with every character other than a letter or digit as `_XX` in hex.
pub fn parse_map_cache(text: &str) -> HashMap<String, CacheFacts> {
    fn decode(key: &str) -> String {
        let bytes = key.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut at = 0;
        while at < bytes.len() {
            let hex = bytes
                .get(at + 1..at + 3)
                .and_then(|pair| std::str::from_utf8(pair).ok())
                .and_then(|pair| u8::from_str_radix(pair, 16).ok());
            match (bytes[at], hex) {
                (b'_', Some(byte)) => {
                    out.push(byte);
                    at += 3;
                }
                (byte, _) => {
                    out.push(byte);
                    at += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).to_lowercase()
    }
    let mut found = HashMap::new();
    let mut current: Option<(String, CacheFacts)> = None;
    for line in text.lines().map(str::trim) {
        if let Some(key) = line.strip_prefix("MapCache ") {
            let path = decode(key.trim());
            let folder = path
                .rsplit(['\\', '/'])
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            current = Some((
                folder,
                CacheFacts {
                    multiplayer: false,
                    players: 0,
                },
            ));
        } else if line.eq_ignore_ascii_case("END") {
            if let Some((folder, facts)) = current.take()
                && !folder.is_empty()
            {
                found.entry(folder).or_insert(facts);
            }
        } else if let (Some((_, facts)), Some((name, value))) =
            (current.as_mut(), line.split_once('='))
        {
            match name.trim() {
                "isMultiplayer" => facts.multiplayer = value.trim().eq_ignore_ascii_case("yes"),
                "numPlayers" => facts.players = value.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    found
}

fn file_size(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
}

/// Keys the user maps of a client `mapcache.json` by the lower-case folder name, where the game writes a path as ANSI bytes with each byte above 127 as the Latin-1 code point.
pub fn parse_client_map_cache(text: &str) -> HashMap<String, CacheFacts> {
    #[derive(serde::Deserialize)]
    struct File {
        version: u32,
        maps: Vec<Map>,
    }
    #[derive(serde::Deserialize)]
    struct Map {
        path: String,
        multiplayer: bool,
        players: u32,
    }
    let mut found = HashMap::new();
    let Ok(file) = serde_json::from_str::<File>(text) else {
        return found;
    };
    if file.version != 2 {
        return found;
    }
    for map in file.maps {
        let parts: Vec<&str> = map.path.split('\\').collect();
        if let [root, maps, folder, file] = parts[..]
            && root.eq_ignore_ascii_case("userdata")
            && maps.eq_ignore_ascii_case("maps")
            && file.to_lowercase() == format!("{}.map", folder.to_lowercase())
        {
            found.entry(folder.to_lowercase()).or_insert(CacheFacts {
                multiplayer: map.multiplayer,
                players: map.players,
            });
        }
    }
    found
}

/// The maps of the user data folder, with the facts of the client's `mapcache.json`.
pub fn user_maps(user_data: &Path, client_cache: &Path) -> Vec<MapEntry> {
    let Ok(entries) = fs::read_dir(user_data.join("Maps")) else {
        return Vec::new();
    };
    let cache = fs::read(client_cache)
        .map(|bytes| parse_client_map_cache(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default();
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
                cache: cache.get(&name.to_lowercase()).copied(),
                name,
            })
        })
        .collect();
    maps.sort_by_key(|map| map.name.to_lowercase());
    maps
}

/// The official maps in the archives below the game folder, where every `Maps\<name>\<name>.map` entry counts and the first archive by name that has a map wins, like the game.
pub fn official_maps(game_dir: &Path) -> Vec<MapEntry> {
    // The game loads archives from subfolders too, as Steam's Zero Hour keeps Generals' maps in `ZH_Generals\maps.big`, and links are not entered.
    let mut archives = Vec::new();
    let mut folders = vec![game_dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && !crate::platform::junction::is_link(&path) {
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
        // The archive's own cache describes its maps.
        let cache = directory
            .get("maps\\mapcache.ini")
            .and_then(|entry| big::read_entry(&archive, entry).ok())
            .map(|bytes| parse_map_cache(&String::from_utf8_lossy(&bytes)))
            .unwrap_or_default();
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
                    cache: cache.get(folder).copied(),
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

/// The preview of a map, shrunk to fit [`THUMBNAIL_SIZE`], and `None` without a readable one.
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

/// The map a replay names in its game info, `M=<two digits><path>`, for example `M=00userdata/maps/tansooo`, as a [`MapEntry::key`].
pub fn replay_map_key(game_info: &str) -> Option<String> {
    let value = game_info
        .split(';')
        .find_map(|field| field.strip_prefix("M="))?;
    let path = value.get(2..)?.replace('\\', "/").to_lowercase();
    (!path.is_empty()).then_some(path)
}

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
        let found = user_maps(dir.path(), Path::new(""));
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
        assert!(user_maps(&dir.path().join("missing"), Path::new("")).is_empty());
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
        // Archives in subfolders count too, as with Steam's `ZH_Generals\maps.big`.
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

    /// Lists the real maps from `GENONLINE_USER_DATA` and `GENONLINE_ZH_DIR`, decodes every preview, and finds the map of every replay. It also prints the counts.
    #[test]
    #[ignore = "reads the real user data folder and game folder named by GENONLINE_USER_DATA and GENONLINE_ZH_DIR"]
    fn real_maps_have_thumbnails_and_replays_find_their_map() {
        let var = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        let (user_data, game_dir) = (var("GENONLINE_USER_DATA"), var("GENONLINE_ZH_DIR"));
        let mut maps = user_maps(&user_data, Path::new(""));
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
            if let Ok(header) = crate::content::replays::read_header(&entry.path())
                && let Some(key) = header.map_key()
            {
                if keys.contains(key.as_str()) {
                    found += 1;
                } else {
                    missing.push(key);
                }
            }
        }
        let selectable = |official: bool| {
            maps.iter()
                .filter(|map| map.official == official && map.selectable())
                .count()
        };
        println!(
            "{} maps ({} official), offered in skirmish and multiplayer: {} official, {} user; {previews} previews, {decoded} decoded; replay maps found {found}, missing {missing:?}",
            maps.len(),
            maps.iter().filter(|map| map.official).count(),
            selectable(true),
            selectable(false)
        );
        assert_eq!(decoded, previews, "every preview decodes");
        assert!(found > 0);
    }

    #[test]
    fn the_map_cache_marks_the_maps_of_the_skirmish_and_multiplayer_lists() {
        let text = "; FILE: Maps\\MapCache.ini\r\n\
            MapCache maps_5Calpine_20assault_5Calpine_20assault_2Emap\r\n  isOfficial = yes\r\n  isMultiplayer = yes\r\n  numPlayers = 4\r\nEND\r\n\r\n\
            MapCache maps_5C_5Fart_20review_5C_5Fart_20review_2Emap\r\n  isMultiplayer = no\r\n  numPlayers = 1\r\nEND\r\n";
        let cache = parse_map_cache(text);
        assert_eq!(
            cache.get("alpine assault"),
            Some(&CacheFacts {
                multiplayer: true,
                players: 4
            })
        );
        assert_eq!(cache.get("_art review").map(|c| c.multiplayer), Some(false));

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("MapsZH.big"),
            big::build(&[
                ("Maps\\MapCache.ini", text.as_bytes()),
                ("Maps\\Alpine Assault\\Alpine Assault.map", b"alpine"),
                ("Maps\\_Art Review\\_Art Review.map", b"art"),
                ("Maps\\Uncached\\Uncached.map", b"?"),
            ]),
        )
        .unwrap();
        let official = official_maps(dir.path());
        let shown: Vec<&str> = official
            .iter()
            .filter(|map| map.selectable())
            .map(|map| map.name.as_str())
            .collect();
        assert_eq!(
            shown,
            ["Alpine Assault"],
            "campaign, test and uncached maps are not offered"
        );
        // The user cache decides for the player's maps, and a map it does not know yet is shown.
        let user = dir.path().join("user");
        for name in ["Mine", "Solo"] {
            fs::create_dir_all(user.join("Maps").join(name)).unwrap();
            fs::write(
                user.join("Maps").join(name).join(format!("{name}.map")),
                b"m",
            )
            .unwrap();
        }
        let client_cache = dir.path().join("mapcache.json");
        fs::write(&client_cache, cache_json()).unwrap();
        let mine: Vec<(String, bool)> = user_maps(&user, &client_cache)
            .into_iter()
            .map(|map| (map.name.clone(), map.selectable()))
            .collect();
        assert_eq!(mine, [("Mine".into(), true), ("Solo".into(), false)]);
    }

    fn cache_json() -> String {
        let entry = |path: &str, multiplayer: bool, players: u32| {
            format!(
                r#"{{"path":"{}","fileSize":1,"crc":2,"multiplayer":{multiplayer},"players":{players},"objects":[]}}"#,
                path.replace('\\', "\\\\")
            )
        };
        format!(
            r#"{{"version":2,"generator":"Generals Online","maps":[{},{},{},{}]}}"#,
            entry("UserData\\Maps\\Solo\\Solo.map", false, 1),
            entry("UserData\\Maps\\Duel\\Duel.map", true, 2),
            entry("Maps\\Alpine Assault\\Alpine Assault.map", true, 4),
            entry("UserData\\Maps\\Other\\Elsewhere.map", true, 8),
        )
    }

    #[test]
    fn the_client_map_cache_gives_the_facts_of_the_user_maps_only() {
        let facts = parse_client_map_cache(&cache_json());
        assert_eq!(
            facts.get("solo"),
            Some(&CacheFacts {
                multiplayer: false,
                players: 1
            })
        );
        assert_eq!(facts.get("duel").map(|facts| facts.players), Some(2));
        assert_eq!(
            facts.len(),
            2,
            "official and mismatched entries are ignored"
        );
        let latin1 = r#"{"version":2,"maps":[{"path":"UserData\\Maps\\Café\\Café.map","multiplayer":true,"players":2}]}"#;
        assert!(parse_client_map_cache(latin1).contains_key("caf\u{e9}"));
    }

    #[test]
    fn a_damaged_or_other_version_client_map_cache_gives_no_facts() {
        let other_version = cache_json().replace("\"version\":2", "\"version\":3");
        for text in ["", "not json", "{", r#"{"version":2}"#, &other_version] {
            assert!(parse_client_map_cache(text).is_empty(), "{text}");
        }
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user");
        fs::create_dir_all(user.join("Maps").join("Solo")).unwrap();
        fs::write(user.join("Maps").join("Solo").join("Solo.map"), b"m").unwrap();
        for cache in [dir.path().join("missing.json"), dir.path().to_path_buf()] {
            let maps = user_maps(&user, &cache);
            assert_eq!(maps.len(), 1);
            assert!(maps[0].cache.is_none() && maps[0].selectable());
        }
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
