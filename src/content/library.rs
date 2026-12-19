//! The rows of the Replays and Maps pages show the game's replays and maps with their map thumbnails, the client that plays each replay, and the source of each map.
//! The launcher shows them in `src/gui/library_ui.rs`, and everything here runs off the UI thread.

use crate::{
    content::{
        maps::{self, MapEntry, Thumbnail},
        replays::{self, CrcKind, DataSet, LegacyData, Player, PublishedClient},
    },
    delivery::Bucket,
    delivery::replays::{self as replay_list, Needs, ReplayIndex},
    game::{
        datapacks::{self, PackName},
        detect::Game,
        launch::{self, LaunchError, LaunchOptions, LaunchPlan},
        layout,
        legacy_player::{self, Folders, Sandbox},
        retail_player::{self, RetailExe},
        versions,
    },
    inicheck::{client::GameFiles, engine::Source, paths::walk_files},
    ntr,
    platform::vcruntime::RuntimeVersion,
    text::i18n::Language,
    tr,
};
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::SystemTime,
};

/// One row of a page, where the launcher turns the thumbnail into an image on the UI thread.
pub struct Row {
    pub title: String,
    pub detail: String,
    /// A third line: a replay's date, length and how it ended, or when a map was added.
    pub facts: String,
    pub note: String,
    pub tone: &'static str,
    pub thumbnail: Option<Thumbnail>,
    /// A replay's file and the client that plays it, and `None` for a map.
    pub replay: Option<ReplayTarget>,
    /// What the search matches, lower case: the name, and for a replay its players and map.
    pub search: String,
    /// A replay's time (seconds since 1970), for the date filter and the order.
    pub time: i64,
    /// A replay a client on this machine plays.
    pub playable: bool,
    /// A map shipped with the game.
    pub official: bool,
    /// A map's start positions, 0 when the game's cache does not say.
    pub players: u32,
    /// The folder of a map of the player's that Delete moves to the Recycle Bin, and `None` for an
    /// official map, a quick match map the launcher manages, and a replay.
    pub deletable: Option<PathBuf>,
}

/// The folder names below `Maps` of the maps the launcher installed, in lower case: the map packs'
/// and the quick match maps the legacy update recorded in the inventory of the game folder.
fn managed_maps(retail: &Path, map_records: &Path) -> std::collections::HashSet<String> {
    let mut managed = crate::delivery::packs::placed_map_folders(map_records);
    managed.extend(legacy_managed_maps(retail));
    managed
}

fn legacy_managed_maps(retail: &Path) -> std::collections::HashSet<String> {
    crate::game::inventory::load(retail)
        .map(|inventory| inventory.files)
        .unwrap_or_default()
        .into_iter()
        .filter(|file| {
            file.root
                .eq_ignore_ascii_case(crate::game::inventory::DOCUMENTS_ROOT)
        })
        .filter_map(|file| {
            let path = crate::game::inventory::normalize_path(&file.path).to_lowercase();
            let rest = path.strip_prefix("maps/")?;
            Some(rest.split('/').next()?.to_owned())
        })
        .filter(|folder| !folder.is_empty())
        .collect()
}

/// The order of a page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    Name,
    Players,
}

/// The search and the filters of a page, where a filter left at its default lets every row pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// Words that must all appear in [`Row::search`], in any case.
    pub text: String,
    pub playable_only: bool,
    /// Replays of the last this many days only.
    pub within_days: Option<u32>,
    /// Official maps only, or custom maps only.
    pub official: Option<bool>,
    /// Maps with this many start positions only.
    pub players: Option<u32>,
    pub sort: Sort,
}

/// Returns the indexes of the rows that `query` lets pass, in the order it asks for, where `now` is the current time in seconds since 1970.
pub fn select(rows: &[Row], query: &Query, now: i64) -> Vec<usize> {
    let words: Vec<String> = query
        .text
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let mut shown: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            words.iter().all(|word| row.search.contains(word.as_str()))
                && (!query.playable_only || row.playable)
                && query
                    .within_days
                    .is_none_or(|days| now - row.time <= i64::from(days) * 86_400)
                && query
                    .official
                    .is_none_or(|official| row.official == official)
                && query.players.is_none_or(|players| row.players == players)
        })
        .map(|(index, _)| index)
        .collect();
    let name = |index: &usize| rows[*index].title.to_lowercase();
    match query.sort {
        Sort::Newest => shown.sort_by_key(|index| std::cmp::Reverse(rows[*index].time)),
        Sort::Oldest => shown.sort_by_key(|index| rows[*index].time),
        Sort::Name => shown.sort_by_key(name),
        Sort::Players => {
            shown.sort_by_key(|index| (std::cmp::Reverse(rows[*index].players), name(index)))
        }
    }
    shown
}

/// A replay and how it is played.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayTarget {
    pub path: PathBuf,
    /// The client folder that plays it, when one installed client does.
    pub client: Option<PathBuf>,
    /// The legacy build that recorded it and plays it through the legacy player, and the data it
    /// plays with.
    pub legacy: Option<(String, LegacyData)>,
    /// The TheSuperHackers build that plays a retail replay through the legacy player.
    pub retail: Option<RetailExe>,
    /// The replay's map folder, when it is a map of the user data folder.
    pub map_folder: Option<PathBuf>,
    /// The data the replay ran with, `None` when its INI CRC is in no known data set and no installed client and community patch give it.
    pub data: Option<DataSet>,
    /// What has to be downloaded before it plays.
    pub needs: Needs,
}

impl ReplayTarget {
    /// The replay with what was downloaded for it in place, or `None` when some of it is missing.
    pub fn with_downloads(mut self, game_folder: &Path, game: Game) -> Option<Self> {
        if let Some(patch) = self.needs.patch.take() {
            patch_path(game_folder, &patch.release)?;
        }
        if let Some(client) = self.needs.client.take() {
            let version = replay_list::clients(game_folder, game)
                .into_iter()
                .find(|version| version.release == client.release)?;
            self.client = Some(version.folder);
        }
        Some(self)
    }
}

/// What a page reads.
pub struct Sources {
    pub language: Language,
    pub game: Game,
    /// The game's user data folder (`Replays`, `Maps`).
    pub user_data: PathBuf,
    /// The client's `mapcache.json` of the game, which says which user maps are multiplayer maps.
    pub map_cache: PathBuf,
    /// The retail game folder for the official maps, which is empty for none.
    pub retail: PathBuf,
    /// The launcher's game folder of the game, for the installed client versions.
    pub game_folder: Option<PathBuf>,
    /// The records of the map packs of the game (`AppPaths::map_pack_records`).
    pub map_records: PathBuf,
    /// The signed list of what old replays need, once it was fetched.
    pub replay_index: Option<Arc<ReplayIndex>>,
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
    let mut found = maps::user_maps(&sources.user_data, &sources.map_cache);
    if !sources.retail.as_os_str().is_empty() {
        found.extend(maps::official_maps(&sources.retail));
    }
    found
}

/// The installed client versions and the replays they play: the identity their manifest
/// published, else the one computed from their exe ([`replays::local_identity`]).
fn published_clients(sources: &Sources) -> Vec<PublishedClient> {
    let Some(root) = &sources.game_folder else {
        return Vec::new();
    };
    let mut installed = versions::list(root, sources.game);
    for version in replay_list::clients(root, sources.game) {
        if !installed.iter().any(|v| v.release == version.release) {
            installed.push(version);
        }
    }
    installed
        .into_iter()
        .filter_map(|version| {
            let identity = versions::Index::read(&version.folder)?.replay.or_else(|| {
                replays::local_identity(
                    &version.folder.join(sources.game.client_exe()),
                    &sources.retail,
                )
            })?;
            Some(PublishedClient {
                release: version.release,
                identity,
                folder: version.folder,
            })
        })
        .collect()
}

/// The data sets a client can load, each with the INI CRC it gives.
type DataCrcs = Vec<(u32, DataSet)>;
/// The path, size and time of every file an INI CRC is computed from.
type Stamp = Vec<(PathBuf, u64, Option<SystemTime>)>;

/// The INI CRCs of each client folder, kept until one of their files changes, because reading the
/// archives takes seconds.
static DATA_CRCS: Mutex<BTreeMap<PathBuf, (Stamp, DataCrcs)>> = Mutex::new(BTreeMap::new());

/// Finds the data set of a replay that [`replays::data_set_of_either_kind`] does not name, among those
/// the installed clients and community patches give. Files are read only when a replay needs them.
struct InstalledData<'a> {
    sources: &'a Sources,
    packs: Option<Option<Packs>>,
    stamps: HashMap<PathBuf, Stamp>,
}

/// The INI files of the game folder and of the installed community patches.
struct Packs {
    files: GameFiles,
    patches: Vec<(DataSet, Source)>,
    /// What retail and the legacy client compute, which no client folder changes.
    retail: DataCrcs,
}

impl<'a> InstalledData<'a> {
    fn new(sources: &'a Sources) -> Self {
        Self {
            sources,
            packs: None,
            stamps: HashMap::new(),
        }
    }

    /// The data set of a retail replay: the retail data, or an installed community patch that a
    /// TheSuperHackers build computes `ini_crc` with as its `-mod`. The files are read only for a
    /// replay whose INI CRC is not the retail one.
    fn find_retail(&mut self, ini_crc: u32) -> Option<DataSet> {
        let sources = self.sources;
        if replays::data_set_for(sources.game, CrcKind::Retail, ini_crc) == Some(DataSet::Retail) {
            return Some(DataSet::Retail);
        }
        let root = sources.game_folder.as_deref()?;
        let packs = self
            .packs
            .get_or_insert_with(|| read_packs(sources.game, &sources.retail, root))
            .as_ref()?;
        packs
            .patches
            .iter()
            .find(|(_, patch)| packs.files.retail_mod_crc(Some(patch)) == ini_crc)
            .map(|(set, _)| set.clone())
    }

    /// The data set with which `client` computes `ini_crc`, also in the byte order of retail.
    fn find(&mut self, client: &Path, ini_crc: u32) -> Option<DataSet> {
        let sources = self.sources;
        let root = sources.game_folder.as_deref()?;
        if sources.retail.as_os_str().is_empty() {
            return None;
        }
        let baseline = baseline_archive(sources.game, client).ok()?;
        let stamp = self
            .stamps
            .entry(client.to_path_buf())
            .or_insert_with(|| stamp(&sources.retail, root, &baseline));
        let mut cache = DATA_CRCS.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.get(client).is_none_or(|(cached, _)| cached != stamp) {
            let packs = self
                .packs
                .get_or_insert_with(|| read_packs(sources.game, &sources.retail, root))
                .as_ref()?;
            let crcs = client_crcs(&baseline, packs);
            cache.insert(client.to_path_buf(), (stamp.clone(), crcs));
        }
        let (_, crcs) = cache.get(client)?;
        crcs.iter()
            .find(|(crc, _)| *crc == ini_crc)
            .map(|(_, set)| set.clone())
    }
}

/// The installed community patches with their archives: those of the game folder, then those only
/// replays use.
fn patch_archives(root: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    [root.to_path_buf(), layout::replays_dir(root)]
        .into_iter()
        .flat_map(|root| {
            datapacks::installed_versions(&root, datapacks::COMMUNITY_PATCH)
                .into_iter()
                .map(move |version| {
                    let pack = PackName {
                        name: datapacks::COMMUNITY_PATCH.to_owned(),
                        version,
                    };
                    let archive = datapacks::pack_archive(&root, &pack);
                    (pack.version, archive)
                })
        })
}

/// The archive of an installed community patch release.
fn patch_path(root: &Path, release: &str) -> Option<PathBuf> {
    patch_archives(root)
        .find(|(version, _)| version == release)
        .map(|(_, archive)| archive)
}

fn stamp(retail: &Path, root: &Path, baseline: &Path) -> Stamp {
    walk_files(retail, "big")
        .into_iter()
        .chain(walk_files(&retail.join("Data").join("INI"), "ini"))
        .chain(patch_archives(root).map(|(_, archive)| archive))
        .chain([baseline.to_path_buf()])
        .map(|path| {
            let meta = fs::metadata(&path).ok();
            let size = meta.as_ref().map_or(0, fs::Metadata::len);
            (path, size, meta.and_then(|meta| meta.modified().ok()))
        })
        .collect()
}

fn read_packs(game: Game, retail: &Path, root: &Path) -> Option<Packs> {
    let files = GameFiles::read(game.into(), retail)?;
    let patches: Vec<(DataSet, Source)> = patch_archives(root)
        .filter_map(|(version, archive)| {
            let set = DataSet::CommunityPatch(version.into());
            Some((set, files.pack(&archive)?))
        })
        .collect();
    let mut retail = vec![(files.retail_crc(None), DataSet::Retail)];
    for (set, patch) in &patches {
        retail.push((files.retail_crc(Some(patch)), set.clone()));
    }
    Some(Packs {
        files,
        patches,
        retail,
    })
}

fn client_crcs(baseline: &Path, packs: &Packs) -> DataCrcs {
    let mut crcs = packs.retail.clone();
    if let Some(baseline) = packs.files.pack(baseline) {
        crcs.push((packs.files.client_crc(&[&baseline]), DataSet::Retail));
        for (set, patch) in &packs.patches {
            crcs.push((packs.files.client_crc(&[&baseline, patch]), set.clone()));
        }
    }
    crcs
}

/// A file's modification time as the rows show it, and in seconds since 1970.
fn modified(path: &Path) -> (String, i64) {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map(|time| {
            let time = chrono::DateTime::<chrono::Local>::from(time);
            (time.format("%Y-%m-%d %H:%M").to_string(), time.timestamp())
        })
        .unwrap_or_default()
}

/// The parts that are not empty, joined as the rows show them.
fn joined<const N: usize>(parts: [String; N]) -> String {
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// How long the game ran, from the header's start and end times: the frame rate is not fixed
/// (about 30 a second in retail replays, 40 to 60 in Generals Online ones). Empty when the header
/// has no end.
fn game_length(language: Language, start_time: u32, end_time: u32) -> String {
    match end_time.checked_sub(start_time) {
        None | Some(0) => String::new(),
        Some(0..60) => tr!(language, "Under a minute").to_owned(),
        Some(seconds) => tr!(language, "{minutes} min", minutes = seconds / 60),
    }
}

/// The name the replay rows give the retail game.
fn retail_release(game: Game) -> &'static str {
    match game {
        Game::ZeroHour => "Zero Hour 1.04",
        Game::Generals => "Generals 1.08",
    }
}

/// The replays of the user data folder, newest first, each with the thumbnail of its map.
pub fn replay_rows(sources: &Sources) -> Vec<Row> {
    let language = sources.language;
    let maps = all_maps(sources);
    let by_key: HashMap<&str, &MapEntry> = maps.iter().map(|map| (map.key.as_str(), map)).collect();
    let published = published_clients(sources);
    let mut installed = InstalledData::new(sources);
    // The exe CRCs the retail game writes, so its replays can say what recorded them.
    let retail_crcs = (!sources.retail.as_os_str().is_empty())
        .then(|| replays::retail_replay_crcs_of(sources.game, &sources.retail))
        .flatten();
    let retail_exe = (!sources.retail.as_os_str().is_empty())
        .then(|| RetailExe::find(sources.game))
        .flatten()
        .filter(|_| legacy_player::available());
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
            let player = replays::player_for(&header, &published);
            let (client, legacy) = match &player {
                Player::Published(client) => (Some(client.folder.clone()), None),
                Player::Legacy(client) => (
                    None,
                    Some((
                        client.build.clone(),
                        replays::legacy_data_for(client, header.ini_crc),
                    )),
                ),
                Player::Unknown => (None, None),
            };
            let retail = matches!(player, Player::Unknown)
                && retail_crcs.is_some_and(|crcs| crcs.contains(&header.exe_crc));
            // A legacy build and retail compute the INI CRC with the retail byte swaps.
            let kind = if legacy.is_some() || retail {
                CrcKind::Retail
            } else {
                CrcKind::GenOnline
            };
            let data = replays::data_set_of_either_kind(sources.game, kind, header.ini_crc)
                .or_else(|| installed.find(client.as_deref()?, header.ini_crc));
            let (data, needs) = needs(sources, &header, client.is_some(), data);
            // A retail replay's data is the retail data or a community patch as -mod.
            let data = if retail {
                installed.find_retail(header.ini_crc)
            } else {
                data
            };
            let retail = retail.then(|| retail_exe.clone()).flatten().ok_or(retail);
            let map_folder = map.and_then(|map| map.folder.clone());
            // A published client or, through the legacy player, the legacy build plays a replay;
            // a retail one only says what recorded it.
            let (note, tone) = match player {
                _ if !needs.is_empty() => (
                    tr!(
                        language,
                        "Needs {release}",
                        release = needed_releases(&needs)
                    ),
                    "tan",
                ),
                Player::Published(client) => (
                    tr!(
                        language,
                        "Plays with {release}",
                        release = client.release.clone()
                    ),
                    "green",
                ),
                Player::Legacy(client) if matches!(&legacy, Some((_, LegacyData::Unknown))) => (
                    tr!(
                        language,
                        "Plays with {release} and its own data",
                        release = client.build.clone()
                    ),
                    "green",
                ),
                Player::Legacy(client) => (
                    tr!(
                        language,
                        "Plays with {release}",
                        release = client.build.clone()
                    ),
                    "green",
                ),
                Player::Unknown if retail.is_ok() && data.is_none() => (
                    tr!(
                        language,
                        "Plays with {release} and its own data",
                        release = retail.as_ref().map(RetailExe::label).unwrap_or_default()
                    ),
                    "green",
                ),
                Player::Unknown if retail.is_ok() => (
                    tr!(
                        language,
                        "Plays with {release}",
                        release = retail.as_ref().map(RetailExe::label).unwrap_or_default()
                    ),
                    "green",
                ),
                Player::Unknown if retail == Err(true) => (
                    tr!(
                        language,
                        "Recorded with {release}",
                        release = retail_release(sources.game).to_owned()
                    ),
                    "muted",
                ),
                Player::Unknown => (tr!(language, "No known version").to_owned(), "muted"),
            };
            let (date, time) = modified(path);
            let title = path.file_stem()?.to_string_lossy().into_owned();
            let search =
                format!("{title} {} {map_name}", header.players().join(" ")).to_lowercase();
            let detail = joined([map_name, header.players().join(", ")]);
            let facts = joined([
                date,
                game_length(language, header.start_time, header.end_time),
                if header.desync {
                    tr!(language, "Desync").to_owned()
                } else if header.quit_early {
                    tr!(language, "Left early").to_owned()
                } else {
                    String::new()
                },
            ]);
            let playable = client.is_some()
                || needs.client.is_some()
                || retail.is_ok()
                || (legacy.is_some() && legacy_player::available());
            Some(Row {
                title,
                detail,
                facts,
                note,
                tone,
                thumbnail,
                search,
                time,
                playable,
                official: false,
                players: 0,
                deletable: Some(path.clone()),
                replay: Some(ReplayTarget {
                    path: path.clone(),
                    client,
                    legacy,
                    retail: retail.ok(),
                    map_folder,
                    data,
                    needs,
                }),
            })
        })
        .collect()
}

/// What the signed list adds for a replay: its data set when nothing here names it, and the downloads
/// it needs. A replay whose data stays unknown only needs its client.
fn needs(
    sources: &Sources,
    header: &replays::ReplayHeader,
    has_client: bool,
    data: Option<DataSet>,
) -> (Option<DataSet>, Needs) {
    let (Some(index), Some(root)) = (&sources.replay_index, &sources.game_folder) else {
        return (data, Needs::default());
    };
    let Some(client) = index.client_for(header.exe_crc) else {
        return (data, Needs::default());
    };
    let data = data.or_else(|| {
        let listed = client.data.iter().find(|d| d.ini_crc == header.ini_crc)?;
        Some(match &listed.patch {
            Some(release) => DataSet::CommunityPatch(release.clone().into()),
            None => DataSet::Retail,
        })
    });
    let patch = match &data {
        Some(DataSet::CommunityPatch(release)) if patch_path(root, release).is_none() => {
            index.patch(release).cloned()
        }
        _ => None,
    };
    let needs = Needs {
        client: (!has_client).then(|| client.clone()),
        patch,
    };
    (data, needs)
}

/// The releases a download brings, such as `2026.12.2, Community Patch 1.0.1`.
pub fn needed_releases(needs: &Needs) -> String {
    let client = needs.client.as_ref().map(|client| client.release.clone());
    let patch = needs
        .patch
        .as_ref()
        .map(|patch| format!("Community Patch {}", patch.release));
    client
        .into_iter()
        .chain(patch)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Notes the versions a replay plays with that only replays use, so they are kept over older ones.
pub fn mark_played(game_folder: &Path, target: &ReplayTarget) {
    let own = layout::replays_dir(game_folder);
    let patch = match &target.data {
        Some(DataSet::CommunityPatch(release)) => patch_path(game_folder, release)
            .and_then(|archive| archive.parent().map(Path::to_path_buf)),
        _ => None,
    };
    for folder in target.client.iter().chain(&patch) {
        if folder.starts_with(&own) {
            // Only the order of removal depends on it.
            let _ = replay_list::mark_played(folder);
        }
    }
}

/// The maps the game offers in its skirmish and multiplayer lists ([`MapEntry::selectable`]), the
/// user data folder's first, each with its thumbnail.
pub fn map_rows(sources: &Sources) -> Vec<Row> {
    let language = sources.language;
    let managed = managed_maps(&sources.retail, &sources.map_records);
    all_maps(sources)
        .into_iter()
        .filter(MapEntry::selectable)
        .map(|map| {
            let is_managed = !map.official && managed.contains(&map.name.to_lowercase());
            let players = map.cache.map_or(0, |cache| cache.players);
            let added = map
                .folder
                .as_deref()
                .map(|folder| modified(folder).0)
                .and_then(|date| date.get(..10).map(str::to_owned))
                .map(|date| tr!(language, "Added {date}", date));
            Row {
                detail: joined([
                    if players > 0 {
                        ntr!(
                            language,
                            "{count} player",
                            "{count} players",
                            players,
                            count = players
                        )
                    } else {
                        String::new()
                    },
                    format!("{} KB", map.size.div_ceil(1024)),
                ]),
                facts: added.unwrap_or_default(),
                note: if map.official {
                    tr!(language, "Official").to_owned()
                } else if is_managed {
                    tr!(language, "Quick match map").to_owned()
                } else {
                    tr!(language, "Your map").to_owned()
                },
                tone: if map.official || is_managed {
                    "muted"
                } else {
                    "tan"
                },
                deletable: map.folder.clone().filter(|_| !map.official && !is_managed),
                thumbnail: maps::thumbnail(&map.preview),
                search: map.name.to_lowercase(),
                time: 0,
                playable: false,
                official: map.official,
                players,
                title: map.name,
                replay: None,
            }
        })
        .collect()
}

/// The baseline pack a client ships with.
fn baseline_archive(game: Game, client: &Path) -> Result<PathBuf, LaunchError> {
    let data = layout::data_dir(client);
    fs::read_dir(&data)
        .map_err(LaunchError::Spawn)?
        .flatten()
        .filter_map(|entry| datapacks::parse_file_name(&entry.file_name().to_string_lossy()))
        .find(|pack| pack.name == datapacks::baseline(game, "").name)
        .map(|pack| data.join(pack.file_name()))
        .ok_or_else(|| LaunchError::ExecutableMissing(datapacks::baseline(game, "*").file_name()))
}

/// The `-settings` overlay loads the data a replay ran with, which is the client's baseline plus the community patch of that version from `versions\community_patch@<version>`.
/// When the data set is not known, the player's own packs load (`player_include`, the `data.include` of settings.client.json), with the baseline of the client that plays the replay in place of the installed release's: an older client cannot read newer data.
/// It is `None` when the player has no list either, and then the client loads its own baseline.
fn data_overlay(
    game: Game,
    client: &Path,
    game_folder: &Path,
    data: Option<DataSet>,
    player_include: Option<&[String]>,
) -> Result<Option<String>, LaunchError> {
    if data.is_none() && player_include.is_none() {
        return Ok(None);
    }
    let archive = baseline_archive(game, client)?;
    let Some(data) = data else {
        // Both games share settings.client.json, so the list may be the other game's.
        let baselines = [Game::ZeroHour, Game::Generals].map(|g| datapacks::baseline(g, "").name);
        let include: Vec<PathBuf> = player_include
            .unwrap_or_default()
            .iter()
            .map(|entry| match datapacks::parse_entry(entry) {
                Some(pack) if baselines.contains(&pack.name) => archive.clone(),
                _ => PathBuf::from(entry),
            })
            .collect();
        // The player's `data.exclude` stays in effect, as their own packs do.
        return Ok(Some(
            serde_json::json!({ "data": { "include": include } }).to_string(),
        ));
    };
    let mut include = vec![archive];
    include.extend(patch_archive(game_folder, Some(data))?);
    Ok(Some(
        serde_json::json!({ "data": { "include": include, "exclude": [] } }).to_string(),
    ))
}

/// The community patch archive of a data set, which is `None` for retail or unknown data, and a patch that is not installed is an error.
fn patch_archive(
    game_folder: &Path,
    data: Option<DataSet>,
) -> Result<Option<PathBuf>, LaunchError> {
    let Some(DataSet::CommunityPatch(version)) = data else {
        return Ok(None);
    };
    patch_path(game_folder, &version).map(Some).ok_or_else(|| {
        let pack = PackName {
            name: datapacks::COMMUNITY_PATCH.to_owned(),
            version: version.into_owned(),
        };
        LaunchError::ExecutableMissing(
            datapacks::pack_archive(game_folder, &pack)
                .display()
                .to_string(),
        )
    })
}

/// What the start of a legacy build's replay needs besides the replay.
pub struct LegacyInputs<'a> {
    pub folders: &'a Folders,
    pub bucket: &'a dyn Bucket,
    /// The launcher's game folder, for the community patch versions.
    pub game_folder: &'a Path,
    pub retail: &'a Path,
    /// The player's real user data folder, whose display settings the sandbox takes.
    pub user_data: &'a Path,
    /// The new client's `settings.client.json`, for the player's current camera settings.
    pub client_settings: Option<&'a Path>,
    /// `community_patch.file` of the updater settings.
    pub patch_file: &'a str,
    pub options: LaunchOptions,
}

/// The Visual C++ runtime (x86) a replay of a legacy build needs: the newer of `minimum`, which
/// every client needs, and the one its build names. `None` for any other replay.
pub fn legacy_runtime(target: &ReplayTarget, minimum: &str) -> Option<RuntimeVersion> {
    let (build, _) = target.legacy.as_ref()?;
    let parse = |version: &str| RuntimeVersion::parse(version).unwrap_or_default();
    let own = replays::legacy_clients()
        .iter()
        .find(|client| &client.build == build)
        .and_then(|client| client.runtime.as_deref())
        .map_or_else(RuntimeVersion::default, parse);
    Some(parse(minimum).max(own))
}

/// The start of a legacy build's replay through the legacy player (`legacy_player`): the build
/// is downloaded first when it is not there, and the sandbox gets the replay, its map, the
/// community patch it plays with and its own `settings.json`. The patch is the one the build
/// ships when the replay's INI CRC is that patch's, else the installed patch version of its data
/// set, none for retail data, and for data in no known set the one the build ships (if any).
/// Runs off the UI thread.
pub fn plan_legacy_replay(
    target: &ReplayTarget,
    inputs: &LegacyInputs<'_>,
) -> io::Result<LaunchPlan> {
    let missing = |what: String| io::Error::new(io::ErrorKind::NotFound, what);
    let (build, data) = target
        .legacy
        .as_ref()
        .ok_or_else(|| missing("The replay has no legacy build".to_owned()))?;
    let client = replays::legacy_clients()
        .iter()
        .find(|client| &client.build == build)
        .ok_or_else(|| missing(format!("{build} is not in the catalog")))?;
    let bundled = inputs.folders.bundled_patch(build, inputs.patch_file);
    // A patch version that is not installed stops the start before anything is downloaded.
    let installed = match data {
        LegacyData::Patch(version) => patch_archive(
            inputs.game_folder,
            Some(DataSet::CommunityPatch((*version).into())),
        )
        .map_err(|error| missing(error.to_string()))?,
        _ => None,
    };
    let player = legacy_player::install_player(inputs.folders)?;
    let exe =
        legacy_player::prepare_client(client, inputs.folders, inputs.bucket, inputs.patch_file)?;
    let patch = match data {
        LegacyData::Patch(_) => installed,
        LegacyData::Retail => None,
        LegacyData::Bundled => Some(bundled),
        LegacyData::Unknown => Some(bundled).filter(|bundled| bundled.is_file()),
    };
    let name = legacy_player::prepare_documents(
        inputs.folders,
        &Sandbox {
            game: Game::ZeroHour,
            replay: &target.path,
            map: target.map_folder.as_deref(),
            patch: patch.as_deref(),
            patch_file: inputs.patch_file,
            real_user_data: inputs.user_data,
            client_settings: inputs.client_settings,
        },
    )?;
    Ok(legacy_player::plan(
        &player,
        &exe,
        inputs.retail,
        inputs.folders,
        name,
        &[],
        inputs.options,
    ))
}

/// What a retail replay's start needs besides the replay.
pub struct RetailInputs<'a> {
    pub folders: &'a Folders,
    pub game: Game,
    /// The launcher's game folder, for the community patch versions.
    pub game_folder: &'a Path,
    pub retail: &'a Path,
    /// The player's real user data folder, whose display settings the sandbox takes.
    pub user_data: &'a Path,
    /// The new client's `settings.client.json`, for the player's current camera settings.
    pub client_settings: Option<&'a Path>,
    pub options: LaunchOptions,
    /// Opens the URL of the pinned TheSuperHackers release.
    pub fetch: retail_player::Fetch<'a>,
}

/// The start of a retail replay through the legacy player: the TheSuperHackers build of
/// [`ReplayTarget::retail`] (the pinned release is downloaded first when it is not there), the
/// sandbox with the replay and its map, and the community patch of its data set as `-mod`.
pub fn plan_retail_replay(
    target: &ReplayTarget,
    inputs: &RetailInputs<'_>,
) -> io::Result<LaunchPlan> {
    let missing = |what: String| io::Error::new(io::ErrorKind::NotFound, what);
    let player_exe = target
        .retail
        .as_ref()
        .ok_or_else(|| missing("The replay is no retail replay".to_owned()))?;
    // A patch version that is not installed stops the start before anything is downloaded.
    let patch = match &target.data {
        Some(DataSet::CommunityPatch(version)) => Some(
            patch_path(inputs.game_folder, version)
                .ok_or_else(|| missing(format!("Community patch {version} is not installed")))?,
        ),
        _ => None,
    };
    let player = legacy_player::install_player(inputs.folders)?;
    let exe = retail_player::prepare_release(player_exe.0, inputs.folders, inputs.fetch)?;
    let name = legacy_player::prepare_documents(
        inputs.folders,
        &Sandbox {
            game: inputs.game,
            replay: &target.path,
            map: target.map_folder.as_deref(),
            patch: None,
            patch_file: "",
            real_user_data: inputs.user_data,
            client_settings: inputs.client_settings,
        },
    )?;
    let extra: Vec<std::ffi::OsString> = patch
        .into_iter()
        .flat_map(|patch| ["-mod".into(), patch.into_os_string()])
        .collect();
    Ok(legacy_player::plan(
        &player,
        &exe,
        inputs.retail,
        inputs.folders,
        name,
        &extra,
        inputs.options,
    ))
}

/// The replay starts the plain exe of its client, never Easy Anti-Cheat, with `-replay`, `-setCwd`, the data the replay ran with as a `-settings` overlay that saves nothing, and the player's window options.
/// `player_include` is the player's `data.include`, used when the replay's data set is not known.
pub fn plan_replay(
    game: Game,
    target: &ReplayTarget,
    game_folder: &Path,
    retail: &Path,
    service_folder: &Path,
    player_include: Option<&[String]>,
    options: LaunchOptions,
) -> Result<LaunchPlan, LaunchError> {
    let client = target
        .client
        .as_deref()
        .ok_or_else(|| LaunchError::ExecutableMissing(game.client_exe()))?;
    let overlay = data_overlay(
        game,
        client,
        game_folder,
        target.data.clone(),
        player_include,
    )?;
    let overlays = Vec::from_iter(overlay);
    launch::plan_game_launch(&launch::GameLaunchInputs {
        game,
        game_folder: client,
        retail_dir: retail,
        anticheat: "",
        protected_start: None,
        eac_installed: false,
        service_folder,
        overlays: &overlays,
        incoming_args: &["-replay".into(), target.path.clone().into_os_string()],
        options,
        offline: true,
        pending_restart: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replay_says_how_long_its_game_ran() {
        let english = Language::English;
        assert_eq!(game_length(english, 100, 100), "");
        assert_eq!(game_length(english, 100, 0), "", "an end before the start");
        assert_eq!(game_length(english, 100, 159), "Under a minute");
        // A Generals Online match: 36,158 frames in 626 seconds.
        assert_eq!(game_length(english, 1000, 1626), "10 min");
        assert_eq!(joined(["a".into(), String::new(), "b".into()]), "a · b");
    }

    fn row(
        title: &str,
        search: &str,
        time: i64,
        playable: bool,
        official: bool,
        players: u32,
    ) -> Row {
        Row {
            title: title.into(),
            detail: String::new(),
            facts: String::new(),
            note: String::new(),
            tone: "muted",
            thumbnail: None,
            replay: None,
            search: search.into(),
            time,
            playable,
            official,
            players,
            deletable: None,
        }
    }

    #[test]
    fn only_the_players_own_maps_can_be_deleted_not_the_quick_match_ones() {
        let dir = tempfile::tempdir().unwrap();
        let (user_data, retail) = (dir.path().join("user"), dir.path().join("retail"));
        for name in ["Mine", "QM Arena"] {
            let folder = user_data.join("Maps").join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join(format!("{name}.map")), b"CkMp").unwrap();
        }
        fs::create_dir_all(&retail).unwrap();
        fs::write(
            retail.join(crate::game::inventory::FILE_NAME),
            r#"{"files":[{"root":"documents","path":"Maps/QM Arena/QM Arena.map"},{"root":"install","path":"Maps/Mine/x"}]}"#,
        )
        .unwrap();
        let sources = Sources {
            language: Language::English,
            game: Game::ZeroHour,
            user_data: user_data.clone(),
            retail,
            game_folder: None,
            map_cache: PathBuf::new(),
            map_records: PathBuf::new(),
            replay_index: None,
        };
        let rows = map_rows(&sources);
        let of = |title: &str| rows.iter().find(|row| row.title == title).unwrap();
        assert_eq!(
            of("Mine").deletable,
            Some(user_data.join("Maps").join("Mine"))
        );
        assert_eq!(of("QM Arena").deletable, None);
        assert_eq!(of("QM Arena").note, "Quick match map");
    }

    #[test]
    fn the_search_and_the_filters_pick_and_order_the_rows() {
        const DAY: i64 = 86_400;
        let now = 100 * DAY;
        let replays = [
            row(
                "Last Replay",
                "last replay alice bob tansooo",
                now - DAY,
                true,
                false,
                0,
            ),
            row(
                "Old",
                "old alice carol alpine assault",
                now - 40 * DAY,
                false,
                false,
                0,
            ),
            row("Week", "week dave tansooo", now - 6 * DAY, true, false, 0),
        ];
        let pick = |query: Query| select(&replays, &query, now);
        assert_eq!(pick(Query::default()), [0, 2, 1], "newest first");
        assert_eq!(
            pick(Query {
                text: "ALICE".into(),
                ..Query::default()
            }),
            [0, 1]
        );
        assert_eq!(
            pick(Query {
                text: "alice tansooo".into(),
                ..Query::default()
            }),
            [0],
            "every word must match"
        );
        assert_eq!(
            pick(Query {
                playable_only: true,
                sort: Sort::Oldest,
                ..Query::default()
            }),
            [2, 0]
        );
        assert_eq!(
            pick(Query {
                within_days: Some(7),
                ..Query::default()
            }),
            [0, 2]
        );
        let maps = [
            row("Tournament Desert", "tournament desert", 0, false, true, 2),
            row("Alpine Assault", "alpine assault", 0, false, true, 4),
            row("My Map", "my map", 0, false, false, 4),
        ];
        let pick = |query: Query| select(&maps, &query, now);
        assert_eq!(
            pick(Query {
                sort: Sort::Name,
                ..Query::default()
            }),
            [1, 2, 0]
        );
        assert_eq!(
            pick(Query {
                official: Some(false),
                sort: Sort::Name,
                ..Query::default()
            }),
            [2]
        );
        assert_eq!(
            pick(Query {
                players: Some(4),
                sort: Sort::Players,
                ..Query::default()
            }),
            [1, 2],
            "most players first, then by name"
        );
    }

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
            map_cache: PathBuf::new(),
            map_records: PathBuf::new(),
            replay_index: None,
        };
        let rows = replay_rows(&sources);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.title, "Last Replay");
        assert_eq!(row.detail, "Tansooo · Alice, Bob");
        assert!(row.facts.starts_with("20"), "the date leads: {}", row.facts);
        assert_eq!(
            (row.note.as_str(), row.tone),
            ("Plays with 062026", "green"),
            "a legacy build's replay plays through the legacy player"
        );
        assert_eq!(row.playable, legacy_player::available());
        let target = row.replay.as_ref().unwrap();
        assert_eq!(
            target.legacy,
            Some(("062026".to_owned(), LegacyData::Retail))
        );
        assert_eq!(target.client, None);
        assert_eq!(target.map_folder.as_deref(), Some(map.as_path()));
        assert_eq!(
            target.data,
            Some(DataSet::Retail),
            "the retail flavour of the INI CRC"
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

    fn client_folder(root: &Path) -> PathBuf {
        let client = root.join("versions").join("genonline_zerohour@2026.11.0");
        fs::create_dir_all(client.join("data")).unwrap();
        fs::write(client.join(Game::ZeroHour.client_exe()), b"MZ").unwrap();
        fs::write(client.join("genonline_zerohour_protected.exe"), b"MZ").unwrap();
        fs::write(
            client.join("data").join("genonline_zerohour@2026.11.0.gpk"),
            b"BIGF",
        )
        .unwrap();
        client
    }

    #[test]
    fn a_replay_starts_the_plain_client_with_its_data_and_saves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (root, retail) = (dir.path().join("zerohour"), dir.path().join("retail"));
        let client = client_folder(&root);
        let patch = root.join("versions").join("community_patch@1.0.1");
        fs::create_dir_all(&patch).unwrap();
        fs::write(patch.join("community_patch.gpk"), b"BIGF").unwrap();
        let replay = dir.path().join("Replays").join("Last Replay.rep");
        let service = dir.path().join("genonline");
        let options = LaunchOptions {
            windowed: true,
            width: 1280,
            height: 720,
        };
        let target = |data| ReplayTarget {
            path: replay.clone(),
            client: Some(client.clone()),
            legacy: None,
            retail: None,
            map_folder: None,
            data,
            needs: Needs::default(),
        };
        let plan = plan_replay(
            Game::ZeroHour,
            &target(Some(DataSet::CommunityPatch("1.0.1".into()))),
            &root,
            &retail,
            &service,
            None,
            options,
        )
        .unwrap();
        assert_eq!(plan.exe_path, client.join(Game::ZeroHour.client_exe()));
        assert!(!plan.easy_anticheat && plan.offline);
        assert_eq!(plan.working_dir, retail);
        let args: Vec<String> = plan
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &args[..4],
            [
                "-replay",
                &replay.to_string_lossy(),
                "-setCwd",
                &retail.to_string_lossy()
            ]
        );
        assert_eq!(
            &args[4..6],
            [
                "-settings",
                &crate::settings::client::service_folder_overlay(&service)
            ]
        );
        assert_eq!(args[6], "-settings");
        let overlay: serde_json::Value = serde_json::from_str(&args[7]).unwrap();
        assert_eq!(
            overlay["data"]["include"],
            serde_json::json!([
                client.join("data").join("genonline_zerohour@2026.11.0.gpk"),
                patch.join("community_patch.gpk")
            ])
        );
        assert!(args.ends_with(&[
            "-win".into(),
            "-xres".into(),
            "1280".into(),
            "-yres".into(),
            "720".into()
        ]));
        // Retail data uses the baseline alone, and an unknown data set without a list of the player
        // leaves the client to its own baseline.
        let plan = plan_replay(
            Game::ZeroHour,
            &target(Some(DataSet::Retail)),
            &root,
            &retail,
            &service,
            None,
            options,
        )
        .unwrap();
        let overlay: serde_json::Value =
            serde_json::from_str(&plan.args[7].to_string_lossy()).unwrap();
        assert_eq!(overlay["data"]["include"].as_array().unwrap().len(), 1);
        let plan = plan_replay(
            Game::ZeroHour,
            &target(None),
            &root,
            &retail,
            &service,
            None,
            options,
        )
        .unwrap();
        assert_eq!(
            plan.args.iter().filter(|arg| *arg == "-settings").count(),
            1
        );
        // A patch that is not installed, or no client, is an error and starts nothing.
        assert!(
            plan_replay(
                Game::ZeroHour,
                &target(Some(DataSet::CommunityPatch("1.0.0".into()))),
                &root,
                &retail,
                &service,
                None,
                options
            )
            .is_err()
        );
        let none = ReplayTarget {
            client: None,
            ..target(None)
        };
        assert!(
            plan_replay(
                Game::ZeroHour,
                &none,
                &root,
                &retail,
                &service,
                None,
                options
            )
            .is_err()
        );
    }

    #[test]
    fn a_replay_names_the_installed_patch_it_ran_with_in_either_byte_order() {
        use crate::inicheck::big;
        let dir = tempfile::tempdir().unwrap();
        let (root, retail) = (dir.path().join("zerohour"), dir.path().join("retail"));
        let client = client_folder(&root);
        let build_time = replays::BuildTime::parse_iso("2026-12-06T20:12:02").unwrap();
        versions::Index {
            release: "2026.11.0".into(),
            sequence: 1,
            files: Vec::new(),
            replay: Some(replays::ReplayIdentity {
                exe_crc: 0x1234_5678,
                compatible_exe_crcs: Vec::new(),
                build_time,
            }),
        }
        .write(&client)
        .unwrap();
        let archive = |path: PathBuf, file: &str, text: &[u8]| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, big::build(&[(file, text)])).unwrap();
            path
        };
        archive(
            retail.join("INIZH.big"),
            "Data\\INI\\Weapon.ini",
            b"retail weapon",
        );
        let baseline = archive(
            client.join("data").join("genonline_zerohour@2026.11.0.gpk"),
            "Data\\INI\\Multiplayer\\Colors.ini",
            b"colors",
        );
        let patch = |version: &str, text: &[u8]| {
            let folder = root
                .join("versions")
                .join(format!("community_patch@{version}"));
            archive(
                folder.join("community_patch.gpk"),
                "Data\\INI\\Weapon.ini",
                text,
            )
        };
        let old = patch("1.0.1", b"old patch weapon");
        patch("1.1.0", b"new patch weapon");
        let files = GameFiles::read(Game::ZeroHour.into(), &retail).unwrap();
        let (base_pack, old_pack) = (files.pack(&baseline).unwrap(), files.pack(&old).unwrap());
        let sources = Sources {
            language: Language::English,
            game: Game::ZeroHour,
            user_data: dir.path().join("user"),
            retail: retail.clone(),
            game_folder: Some(root.clone()),
            map_cache: PathBuf::new(),
            map_records: PathBuf::new(),
            replay_index: None,
        };
        fs::create_dir_all(sources.user_data.join("Replays")).unwrap();
        let data = |ini_crc: u32| {
            let mut replay = b"GENREP".to_vec();
            replay.extend([0u8; 22]);
            for text in ["Last Replay", "", "Version 1.04", "Dec  6 2026 20:12:02"] {
                if text.is_empty() {
                    replay.extend([0u8; 16]);
                    continue;
                }
                replay.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
            }
            replay.extend(((1u32 << 16) | 4).to_le_bytes());
            replay.extend(0x1234_5678u32.to_le_bytes());
            replay.extend(ini_crc.to_le_bytes());
            replay.extend(b"US=1;M=00maps/x;S=HAlice,0:X:;\0");
            fs::write(sources.user_data.join("Replays").join("a.rep"), replay).unwrap();
            let rows = replay_rows(&sources);
            let target = rows[0].replay.clone().unwrap();
            assert_eq!(target.client.as_deref(), Some(client.as_path()));
            target.data
        };
        let patched = Some(DataSet::CommunityPatch("1.0.1".into()));
        let recorded = files.client_crc(&[&base_pack, &old_pack]);
        assert_eq!(data(recorded), patched, "the new client");
        assert_eq!(data(files.retail_crc(Some(&old_pack))), patched, "retail");
        assert_eq!(
            data(files.client_crc(&[&base_pack])),
            Some(DataSet::Retail),
            "no patch"
        );
        assert_eq!(data(recorded ^ 1), None, "a mod");
        // The values are kept only while the files stay the same.
        patch("1.0.1", b"another old patch weapon");
        assert_eq!(data(recorded), None);
    }

    #[test]
    fn a_retail_replay_plays_in_the_pinned_tsh_release_with_its_patch_as_mod() {
        use crate::inicheck::big;
        let dir = tempfile::tempdir().unwrap();
        let (root, retail) = (dir.path().join("zerohour"), dir.path().join("retail"));
        let write = |path: PathBuf, bytes: &[u8]| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        };
        write(
            retail.join("INIZH.big"),
            &big::build(&[("Data\\INI\\Weapon.ini", b"retail weapon")]),
        );
        for script in ["SkirmishScripts.scb", "MultiplayerScripts.scb"] {
            write(retail.join("Data").join("Scripts").join(script), b"script");
        }
        let patch = root
            .join("versions")
            .join("community_patch@1.0.1")
            .join("community_patch.gpk");
        write(
            patch.clone(),
            &big::build(&[("Data\\INI\\Weapon.ini", b"patched weapon")]),
        );
        let files = GameFiles::read(Game::ZeroHour.into(), &retail).unwrap();
        let patched = files.retail_mod_crc(Some(&files.pack(&patch).unwrap()));
        // The Steam game.dat recorded it.
        let exe_crc = replays::retail_replay_crcs_of(Game::ZeroHour, &retail).unwrap()[1];
        let sources = Sources {
            language: Language::English,
            game: Game::ZeroHour,
            user_data: dir.path().join("user"),
            retail: retail.clone(),
            game_folder: Some(root.clone()),
            map_cache: PathBuf::new(),
            map_records: PathBuf::new(),
            replay_index: None,
        };
        let row = |ini_crc: u32| {
            let mut replay = b"GENREP".to_vec();
            replay.extend([0u8; 22]);
            for text in ["Last Replay", "", "Version 1.04", "Mar 11 2005 13:12:11"] {
                if text.is_empty() {
                    replay.extend([0u8; 16]);
                    continue;
                }
                replay.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
            }
            replay.extend(((1u32 << 16) | 4).to_le_bytes());
            replay.extend(exe_crc.to_le_bytes());
            replay.extend(ini_crc.to_le_bytes());
            replay.extend(b"US=1;M=00maps/x;S=HAlice,0:X:;\0");
            write(sources.user_data.join("Replays").join("a.rep"), &replay);
            replay_rows(&sources).remove(0)
        };
        if !legacy_player::available() {
            assert_eq!(row(patched).note, "Recorded with Zero Hour 1.04");
            return;
        }
        let unknown = row(patched ^ 1);
        assert!(unknown.playable);
        assert_eq!(
            unknown.note,
            "Plays with TheSuperHackers weekly-2026-12-11 and its own data"
        );
        let known = row(patched);
        assert_eq!(known.note, "Plays with TheSuperHackers weekly-2026-12-11");
        let mut target = known.replay.unwrap();
        assert_eq!(
            target.retail,
            Some(RetailExe(retail_player::pinned(Game::ZeroHour).unwrap()))
        );
        assert_eq!(target.data, Some(DataSet::CommunityPatch("1.0.1".into())));
        // A stand-in release, as GitHub serves the pinned one.
        let game_exe = b"MZ game".to_vec();
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for (name, bytes) in [
            ("generalszh.exe", game_exe.as_slice()),
            ("DebugWindow.dll", b"dll"),
            ("ParticleEditor.dll", b"dll"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            io::Write::write_all(&mut zip, bytes).unwrap();
        }
        let archive = zip.finish().unwrap().into_inner();
        let release: &'static retail_player::TshBuild =
            Box::leak(Box::new(retail_player::TshBuild {
                game: "zerohour".into(),
                release: "weekly-test".into(),
                archive: "weekly-test/generalszh.zip".into(),
                archive_size: archive.len() as u64,
                archive_sha256: crate::platform::fsutil::sha256_hex_upper(&archive),
                exe: "generalszh.exe".into(),
                exe_sha256: crate::platform::fsutil::sha256_hex_upper(&game_exe),
            }));
        target.retail = Some(RetailExe(release));
        // The player's own options and current camera settings go into the sandbox.
        write(
            sources.user_data.join("Options.ini"),
            b"Resolution = 800 600\n",
        );
        let client_settings = dir.path().join("settings.client.json");
        write(
            client_settings.clone(),
            br#"{"camera":{"min_height":250},"render":{"fps_limit":144}}"#,
        );
        let folders = Folders::new(&dir.path().join("local"));
        let refuse = |url: &str| -> io::Result<Box<dyn io::Read>> {
            assert!(url.ends_with("weekly-test/generalszh.zip"), "{url}");
            Ok(Box::new(io::Cursor::new(archive.clone())))
        };
        let plan = plan_retail_replay(
            &target,
            &RetailInputs {
                folders: &folders,
                game: Game::ZeroHour,
                game_folder: &root,
                retail: &retail,
                user_data: &sources.user_data,
                client_settings: Some(&client_settings),
                options: LaunchOptions {
                    windowed: true,
                    width: 1280,
                    height: 720,
                },
                fetch: &refuse,
            },
        )
        .unwrap();
        let args: Vec<String> = plan
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let exe = folders
            .client("tsh-zerohour@weekly-test")
            .join("generalszh.exe");
        assert_eq!(
            args[1],
            exe.to_string_lossy(),
            "never the game folder's exe"
        );
        let at = args.iter().position(|arg| arg == "-replay").unwrap();
        assert_eq!(args[at + 1], "a.rep");
        let at = args.iter().position(|arg| arg == "-mod").unwrap();
        assert_eq!(args[at + 1], patch.to_string_lossy());
        for name in [
            "Options.ini",
            "Options_Instance02.ini",
            "Options_Instance16.ini",
        ] {
            assert_eq!(
                fs::read(folders.user_data().join(name)).unwrap(),
                b"Resolution = 800 600\n",
                "{name}"
            );
        }
        let legacy: serde_json::Value = serde_json::from_slice(
            &fs::read(
                folders
                    .user_data()
                    .join(r"GeneralsOnlineData\settings.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(legacy["camera"]["min_height"], 250);
        assert!(folders.user_data().join("Replays").join("a.rep").is_file());
    }

    #[test]
    fn a_legacy_replay_needs_the_runtime_of_its_build_or_the_newer_minimum() {
        let target = |legacy: Option<&str>| ReplayTarget {
            path: PathBuf::from("a.rep"),
            client: None,
            legacy: legacy.map(|build| (build.to_owned(), replays::LegacyData::Bundled)),
            retail: None,
            map_folder: None,
            data: None,
            needs: Needs::default(),
        };
        let version = RuntimeVersion::new;
        assert_eq!(
            legacy_runtime(&target(Some("100126_QFE6")), "14.44.35211"),
            Some(version(14, 51, 36247))
        );
        assert_eq!(
            legacy_runtime(&target(Some("021326_QFE2")), "14.44.35211"),
            Some(version(14, 50, 0))
        );
        assert_eq!(
            legacy_runtime(&target(Some("100126_QFE6")), "14.60.1"),
            Some(version(14, 60, 1)),
            "the minimum of every client still counts"
        );
        assert_eq!(legacy_runtime(&target(None), "14.44.35211"), None);
    }

    #[test]
    fn a_replay_with_unknown_data_never_loads_the_baseline_of_another_release() {
        let dir = tempfile::tempdir().unwrap();
        let (root, retail) = (dir.path().join("zerohour"), dir.path().join("retail"));
        let client = client_folder(&root);
        let target = ReplayTarget {
            path: dir.path().join("Last Replay.rep"),
            client: Some(client.clone()),
            legacy: None,
            retail: None,
            map_folder: None,
            data: None,
            needs: Needs::default(),
        };
        let options = LaunchOptions {
            windowed: false,
            width: 1280,
            height: 720,
        };
        let path = |parts: &[&str]| {
            parts
                .iter()
                .fold(root.clone(), |path, part| path.join(part))
                .to_string_lossy()
                .into_owned()
        };
        let service = dir.path().join("genonline");
        let own = r"C:\mods\my mod.big".to_owned();
        let patch = path(&["versions", "community_patch@1.0.1", "community_patch.gpk"]);
        // The list names the installed release through its channel's link, `live` or `test`, and
        // the other game's baseline when that one was started last.
        for (channel, baseline) in [
            ("live", "genonline_zerohour@2026.12.3.gpk"),
            ("test", "genonline_zerohour@2026.12.3.gpk"),
            ("live", "genonline_generals@2026.12.3.gpk"),
        ] {
            let include = [
                own.clone(),
                path(&[channel, "data", baseline]),
                patch.clone(),
            ];
            let plan = plan_replay(
                Game::ZeroHour,
                &target,
                &root,
                &retail,
                &service,
                Some(&include),
                options,
            )
            .unwrap();
            let at = plan
                .args
                .iter()
                .rposition(|arg| arg == "-settings")
                .unwrap();
            let overlay: serde_json::Value =
                serde_json::from_str(&plan.args[at + 1].to_string_lossy()).unwrap();
            assert_eq!(
                overlay,
                serde_json::json!({ "data": { "include": [
                    own,
                    client.join("data").join("genonline_zerohour@2026.11.0.gpk"),
                    patch
                ] } }),
                "the order and the player's other packs stay, and data.exclude is left alone"
            );
        }
    }

    /// The identity computed from the installed client of this machine (`GENONLINE_CLIENT_EXE`,
    /// `GENONLINE_ZH_DIR`) equals what its replay recorded (`GENONLINE_CLIENT_REPLAY`).
    #[test]
    #[ignore = "reads a real client, retail folder and replay named by GENONLINE_CLIENT_EXE, GENONLINE_ZH_DIR and GENONLINE_CLIENT_REPLAY"]
    fn the_computed_identity_of_a_real_client_matches_its_replay() {
        let var = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        let identity =
            replays::local_identity(&var("GENONLINE_CLIENT_EXE"), &var("GENONLINE_ZH_DIR"))
                .unwrap();
        let header = replays::read_header(&var("GENONLINE_CLIENT_REPLAY")).unwrap();
        assert_eq!(identity.exe_crc, header.exe_crc, "{:08X}", identity.exe_crc);
        assert_eq!(Some(identity.build_time), header.build_time);
    }
}
