//! The rows of the Replays and Maps pages: the game's replays and maps with the map thumbnails,
//! which client plays each replay and where each map comes from. The launcher shows them
//! (`src/library_ui.rs`); everything here runs off the UI thread.

use crate::{
    detect::Game,
    i18n::Language,
    maps::{self, MapEntry, Thumbnail},
    replays::{self, Player, PublishedClient},
    tr, versions,
};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

/// One row of a page; the launcher turns the thumbnail into an image on the UI thread.
pub struct Row {
    pub title: String,
    pub detail: String,
    pub note: String,
    pub tone: &'static str,
    pub thumbnail: Option<Thumbnail>,
}

/// What a page reads.
pub struct Sources {
    pub language: Language,
    pub game: Game,
    /// The game's user data folder (`Replays`, `Maps`).
    pub user_data: PathBuf,
    /// The retail game folder, for the official maps; empty for none.
    pub retail: PathBuf,
    /// The launcher's game folder of the game, for the installed client versions.
    pub game_folder: Option<PathBuf>,
}

/// The user data folder of a game: Zero Hour's is the launcher's Documents data folder, Generals'
/// sits beside it.
pub fn user_data(documents_data: &Path, game: Game) -> PathBuf {
    match game {
        Game::ZeroHour => documents_data.to_path_buf(),
        Game::Generals => documents_data
            .parent()
            .unwrap_or(documents_data)
            .join("Command and Conquer Generals Data"),
    }
}

/// Every map the game can load: the user data folder's, then the official ones of the game folder.
fn all_maps(sources: &Sources) -> Vec<MapEntry> {
    let mut found = maps::user_maps(&sources.user_data);
    if !sources.retail.as_os_str().is_empty() {
        found.extend(maps::official_maps(&sources.retail));
    }
    found
}

/// The installed clients that published what replays they play.
fn published_clients(sources: &Sources) -> Vec<PublishedClient> {
    let Some(root) = &sources.game_folder else {
        return Vec::new();
    };
    versions::list(root, sources.game)
        .into_iter()
        .filter_map(|version| {
            let identity = versions::Index::read(&version.folder)?.replay?;
            Some(PublishedClient {
                release: version.release,
                identity,
            })
        })
        .collect()
}

fn modified(path: &Path) -> String {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map(|time| {
            chrono::DateTime::<chrono::Local>::from(time)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// The replays of the user data folder, newest first, each with the thumbnail of its map.
pub fn replay_rows(sources: &Sources) -> Vec<Row> {
    let language = sources.language;
    let maps = all_maps(sources);
    let by_key: HashMap<&str, &MapEntry> = maps.iter().map(|map| (map.key.as_str(), map)).collect();
    let published = published_clients(sources);
    let mut thumbnails = HashMap::<String, Option<Thumbnail>>::new();
    let mut files: Vec<PathBuf> = fs::read_dir(sources.user_data.join("Replays"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("rep"))
        })
        .collect();
    files.sort_by_key(|path| {
        std::cmp::Reverse(fs::metadata(path).and_then(|meta| meta.modified()).ok())
    });
    files
        .iter()
        .filter_map(|path| {
            let header = replays::read_header(path).ok()?;
            let key = header.map_key();
            let map = key.as_deref().and_then(|key| by_key.get(key).copied());
            let map_name = map.map_or_else(
                || {
                    key.as_deref()
                        .map(maps::map_name_of_key)
                        .unwrap_or_default()
                        .to_owned()
                },
                |map| map.name.clone(),
            );
            // One decode per map, however many replays were played on it.
            let thumbnail = map.and_then(|map| {
                thumbnails
                    .entry(map.key.clone())
                    .or_insert_with(|| maps::thumbnail(&map.preview))
                    .clone()
            });
            let (note, tone) = match replays::player_for(&header, &published) {
                Player::Published(client) => (
                    tr!(
                        language,
                        "Plays with {release}",
                        release = client.release.clone()
                    ),
                    "green",
                ),
                Player::Legacy(client) => (
                    tr!(
                        language,
                        "Legacy build {build}",
                        build = client.build.clone()
                    ),
                    "tan",
                ),
                Player::Unknown => (tr!(language, "No known client").to_owned(), "muted"),
            };
            let detail = [header.players().join(", "), map_name, modified(path)]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            Some(Row {
                title: path.file_stem()?.to_string_lossy().into_owned(),
                detail,
                note,
                tone,
                thumbnail,
            })
        })
        .collect()
}

/// The maps, the user data folder's first, each with its thumbnail.
pub fn map_rows(sources: &Sources) -> Vec<Row> {
    let language = sources.language;
    all_maps(sources)
        .into_iter()
        .map(|map| Row {
            detail: format!("{} KB", map.size.div_ceil(1024)),
            note: if map.official {
                tr!(language, "Official").to_owned()
            } else {
                tr!(language, "Your map").to_owned()
            },
            tone: if map.official { "muted" } else { "tan" },
            thumbnail: maps::thumbnail(&map.preview),
            title: map.name,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generals_keeps_its_user_data_beside_zero_hours() {
        let zero_hour =
            Path::new(r"C:\Users\p\Documents\Command and Conquer Generals Zero Hour Data");
        assert_eq!(user_data(zero_hour, Game::ZeroHour), zero_hour);
        assert_eq!(
            user_data(zero_hour, Game::Generals),
            Path::new(r"C:\Users\p\Documents\Command and Conquer Generals Data")
        );
    }

    #[test]
    fn a_replay_row_shows_its_map_thumbnail_players_and_client() {
        let dir = tempfile::tempdir().unwrap();
        let user_data = dir.path().join("user");
        let map = user_data.join("Maps").join("Tansooo");
        fs::create_dir_all(&map).unwrap();
        fs::write(map.join("Tansooo.map"), b"map").unwrap();
        let mut tga = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 24, 0];
        tga.extend([1, 2, 3]);
        fs::write(map.join("Tansooo.tga"), tga).unwrap();
        fs::create_dir_all(user_data.join("Replays")).unwrap();
        // A replay of the 062026 legacy build on that map.
        let mut replay = b"GENREP".to_vec();
        replay.extend([0u8; 14]);
        replay.extend([0u8; 8]);
        for text in ["Last Replay", "", "Version 1.04", "Jun 20 2026 23:29:03"] {
            if text.is_empty() {
                replay.extend([0u8; 16]);
                continue;
            }
            replay.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        replay.extend(((1u32 << 16) | 4).to_le_bytes());
        replay.extend(0x48D6_7663u32.to_le_bytes());
        replay.extend(0xFEAA_E3F3u32.to_le_bytes());
        replay.extend(b"US=1;M=00userdata/maps/tansooo;S=HAlice,0:HBob,1:X:;\0");
        fs::write(user_data.join("Replays").join("Last Replay.rep"), replay).unwrap();
        fs::write(user_data.join("Replays").join("notes.txt"), b"not a replay").unwrap();
        let sources = Sources {
            language: Language::English,
            game: Game::ZeroHour,
            user_data,
            retail: PathBuf::new(),
            game_folder: None,
        };
        let rows = replay_rows(&sources);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.title, "Last Replay");
        assert!(
            row.detail.starts_with("Alice, Bob · Tansooo · "),
            "{}",
            row.detail
        );
        assert_eq!(
            (row.note.as_str(), row.tone),
            ("Legacy build 062026", "tan")
        );
        assert_eq!(
            row.thumbnail.as_ref().map(|t| (t.width, t.height)),
            Some((1, 1))
        );
        let maps = map_rows(&sources);
        assert_eq!(maps.len(), 1);
        assert_eq!(
            (maps[0].title.as_str(), maps[0].note.as_str()),
            ("Tansooo", "Your map")
        );
        assert!(maps[0].thumbnail.is_some());
    }
}
