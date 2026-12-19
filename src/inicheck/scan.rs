use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;

use crate::inicheck::big;
use crate::inicheck::engine::{
    DataExclude, FileData, Setup, Source, SourceKind, is_crc_relevant_for,
};
use crate::inicheck::exclude::ExcludeList;
use crate::inicheck::install::{self, GeneralsOnlineInfo};
use crate::inicheck::known_good::Reference;
use crate::inicheck::paths::{base_name, ends_with_nocase, normalize_key, relative, walk_files};

/// How the Generals fallback folder (the Zero Hour engine loads its archives) is chosen.
#[derive(Debug, Clone, Default)]
pub enum Fallback {
    #[default]
    Auto,
    None,
    Dir(PathBuf),
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub game_dir: PathBuf,
    /// `None` detects the folder from the registry and Documents.
    pub user_data: Option<PathBuf>,
    pub fallback: Fallback,
    /// The new client's game folder, whose installed community patch data pack is used before the Documents copy.
    pub pack_folder: Option<PathBuf>,
    /// Simulated `-mod <path>` argument, which is a file or a folder.
    pub mod_path: Option<PathBuf>,
    /// Simulated `-disableCommunityDataPatch` argument.
    pub disable_patch_arg: bool,
    /// The `settings.client.json` whose `data.exclude` and `data.game_folders.generals` the new client reads.
    pub client_json: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkippedArchive {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct Scan {
    pub options: ScanOptions,
    pub setup: Setup,
    pub user_data: Option<PathBuf>,
    pub generals_root: Option<PathBuf>,
    pub go: Option<GeneralsOnlineInfo>,
    /// Archives the engine skips on purpose, which is `Data\INI\INIZH.big` for GeneralsOnline.
    pub skipped: Vec<SkippedArchive>,
    /// Source id of a community patch that exists but is not loaded because it is disabled in the settings or by an argument, and it is only in `setup.sources`.
    pub patch_not_loaded: Option<usize>,
    /// Loose INI files whose names differ only by case, where one shadows the other.
    pub case_duplicates: Vec<(PathBuf, PathBuf)>,
    pub read_only: Vec<PathBuf>,
}

pub(crate) fn load_archive(
    game: Reference,
    kind: SourceKind,
    path: &Path,
    label: String,
) -> Source {
    let base_lower = base_name(&path.to_string_lossy()).to_ascii_lowercase();
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut src = Source {
        kind,
        location: path.to_path_buf(),
        label,
        base_lower,
        files: BTreeMap::new(),
        total_entries: 0,
        size,
        error: None,
    };
    if size == 0 {
        src.error = Some("the file is empty (0 bytes)".into());
        return src;
    }
    match big::read_directory(path) {
        Err(e) => src.error = Some(e.to_string()),
        Ok((entries, _)) => {
            src.total_entries = entries.len();
            for (key, entry) in entries {
                if !is_crc_relevant_for(game, &key) {
                    continue;
                }
                match big::read_entry(path, &entry) {
                    Ok(bytes) => {
                        src.files.insert(
                            key,
                            FileData {
                                path: entry.path.clone(),
                                bytes: Arc::new(bytes),
                            },
                        );
                    }
                    Err(e) => {
                        src.error = Some(format!("cannot read {}: {e}", entry.path));
                        break;
                    }
                }
            }
        }
    }
    src
}

/// Lists `.big` files recursively and sorted case-insensitively by path, as `loadBigFilesFromDirectory` does in the engine.
fn sorted_bigs(dir: &Path) -> Vec<PathBuf> {
    let mut v = walk_files(dir, "big");
    v.sort_by_cached_key(|p| normalize_key(&relative(dir, p)));
    v
}

/// The archive of a map, which the new clients mount only with their map, where it adds files and
/// never replaces one (`BIGFileSystem::loadArchiveFilesFromDirectory`).
fn is_map_archive(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with("\\map.big") || lower.ends_with("/map.big")
}

/// A path the new Zero Hour client leaves to the Generals folder rule, as `isGeneralsArchivePath`.
fn in_zh_generals(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("zh_generals\\") || lower.contains("zh_generals/")
}

/// Why the new Zero Hour client refuses `folder` as its Generals data, `None` when it takes it
/// (`GenOnlineGameFolder::GeneralsFolderRejection`).
pub(crate) fn generals_folder_rejection(folder: &Path, zero_hour: &Path) -> Option<&'static str> {
    let key = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    let (candidate, zh) = (key(folder), key(zero_hour));
    if candidate == zh {
        return Some("same as the Zero Hour folder");
    }
    if zh.starts_with(&format!("{candidate}\\")) {
        return Some("contains the Zero Hour folder");
    }
    let has = |name: &str| install::find_file_nocase(folder, name).is_some_and(|p| p.is_file());
    if has("INIZH.big") || has("W3DZH.big") {
        return Some("contains Zero Hour archives");
    }
    [
        "INI.big",
        "Textures.big",
        "W3D.big",
        "Terrain.big",
        "Maps.big",
    ]
    .into_iter()
    .any(|name| !has(name))
    .then_some("misses a Generals archive")
}

fn skip_in_go(path: &Path) -> bool {
    // The TheSuperHackers fix in Win32BIGFileSystem.cpp:252-258 applies to Zero Hour builds only.
    ends_with_nocase(&path.to_string_lossy(), "Data\\INI\\INIZH.big")
}

fn loose_source(
    game: Reference,
    game_dir: &Path,
) -> (Source, Vec<(PathBuf, PathBuf)>, Vec<PathBuf>) {
    let mut files = BTreeMap::new();
    let mut dups = Vec::new();
    let mut ro = Vec::new();
    let mut seen: BTreeMap<String, PathBuf> = BTreeMap::new();
    let ini_root = crate::inicheck::install::find_file_nocase(game_dir, "Data")
        .and_then(|d| crate::inicheck::install::find_file_nocase(&d, "INI"));
    if let Some(root) = ini_root {
        for p in walk_files(&root, "ini") {
            let rel = relative(game_dir, &p);
            let key = normalize_key(&rel);
            if !is_crc_relevant_for(game, &key) {
                continue;
            }
            if let Some(prev) = seen.get(&key) {
                dups.push((prev.clone(), p.clone()));
                continue;
            }
            seen.insert(key.clone(), p.clone());
            if std::fs::metadata(&p)
                .map(|m| m.permissions().readonly())
                .unwrap_or(false)
            {
                ro.push(p.clone());
            }
            if let Ok(bytes) = std::fs::read(&p) {
                files.insert(
                    key,
                    FileData {
                        path: rel,
                        bytes: Arc::new(bytes),
                    },
                );
            }
        }
    }
    let n = files.len();
    (
        Source {
            kind: SourceKind::LooseFiles,
            location: game_dir.to_path_buf(),
            label: "loose files under Data\\INI".into(),
            base_lower: String::new(),
            files,
            total_entries: n,
            size: 0,
            error: None,
        },
        dups,
        ro,
    )
}

/// `data.exclude` and `data.game_folders.generals`, which the client reads from the file as they are.
fn client_data(path: &Path) -> (ExcludeList, Option<PathBuf>) {
    let excludes = crate::settings::client::read_value(path, &["data", "exclude"])
        .and_then(|value| {
            value.as_array().map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
        })
        .unwrap_or_default();
    let generals = crate::settings::client::read_value(path, &["data", "game_folders", "generals"])
        .and_then(|value| value.as_str().map(PathBuf::from))
        .filter(|folder| !folder.as_os_str().is_empty());
    (ExcludeList::new(&excludes), generals)
}

/// `applyDataExcludes` unmounts the archives of the game folders that are not retail, and loose
/// files are hidden, both from `loadMods` on.
fn hide_excluded(setup: &mut Setup, game_dir: &Path, excludes: &ExcludeList) {
    if excludes.is_empty() {
        return;
    }
    for &id in &setup.phase_a {
        let source = &setup.sources[id];
        // The client names a game folder archive by its path in the game folder, any other by its full path.
        let path = match source.kind {
            SourceKind::GameArchive => relative(game_dir, &source.location),
            _ => source.location.to_string_lossy().into_owned(),
        };
        if !crate::inicheck::client::is_retail(setup.game, source) && excludes.matches_path(&path) {
            setup.data_exclude.sources.insert(id);
        }
    }
    if let Some(loose) = setup.loose {
        for (key, file) in &setup.sources[loose].files {
            if excludes.matches_path(&file.path) {
                setup.data_exclude.loose.insert(key.clone());
            }
        }
    }
}

pub fn scan(options: ScanOptions) -> Scan {
    let user_data = options.user_data.clone().or_else(install::user_data_dir);
    scan_with_user_data(options, user_data, Reference::ZeroHour, true)
}

pub fn scan_retail(game_dir: &Path, fallback: Fallback) -> Scan {
    scan_retail_for(Reference::ZeroHour, game_dir, fallback)
}

/// No user data folder is read, so no GeneralsOnline community patch and no `-mod` archive are loaded.
pub fn scan_retail_for(game: Reference, game_dir: &Path, fallback: Fallback) -> Scan {
    scan_retail_with(game, game_dir, fallback, true, None)
}

/// [`scan_retail_for`] with the data settings of `client_json`.
pub fn scan_client_for(
    game: Reference,
    game_dir: &Path,
    fallback: Fallback,
    client_json: Option<PathBuf>,
) -> Scan {
    scan_retail_with(game, game_dir, fallback, true, client_json)
}

/// [`scan_retail_for`] in the order of retail and the legacy client, where the first archive by name
/// wins, `ZH_Generals` is one more folder of the game and a map archive is an archive.
pub(crate) fn scan_retail_legacy(game: Reference, game_dir: &Path) -> Scan {
    scan_retail_with(game, game_dir, Fallback::None, false, None)
}

fn scan_retail_with(
    game: Reference,
    game_dir: &Path,
    fallback: Fallback,
    client: bool,
    client_json: Option<PathBuf>,
) -> Scan {
    let options = ScanOptions {
        game_dir: game_dir.to_path_buf(),
        user_data: None,
        fallback,
        pack_folder: None,
        mod_path: None,
        disable_patch_arg: false,
        client_json,
    };
    scan_with_user_data(options, None, game, client)
}

/// `client` follows the new clients: archive tiers, the Generals folder rule and no map archives.
fn scan_with_user_data(
    options: ScanOptions,
    user_data: Option<PathBuf>,
    game: Reference,
    client: bool,
) -> Scan {
    // The skip is a Zero Hour rule, because retail Generals loads such a copy.
    let skip = |p: &Path| game == Reference::ZeroHour && skip_in_go(p);
    let game_dir = options.game_dir.clone();
    let (excludes, configured_generals) = match (&options.client_json, client) {
        (Some(path), true) => client_data(path),
        _ => (ExcludeList::default(), None),
    };
    let mut sources: Vec<Source> = Vec::new();
    let mut phase_a = Vec::new();
    let mut skipped = Vec::new();
    let mut read_only = Vec::new();

    for p in sorted_bigs(&game_dir) {
        let rel = relative(&game_dir, &p);
        if client && (is_map_archive(&rel) || (game == Reference::ZeroHour && in_zh_generals(&rel)))
        {
            continue;
        }
        if skip(&p) {
            skipped.push(SkippedArchive {
                path: p,
                reason: "GeneralsOnline ignores Data\\INI\\INIZH.big copies".into(),
            });
            continue;
        }
        let label = relative(&game_dir, &p);
        let s = load_archive(game, SourceKind::GameArchive, &p, label);
        if !s.files.is_empty()
            && std::fs::metadata(&p)
                .map(|m| m.permissions().readonly())
                .unwrap_or(false)
        {
            read_only.push(p.clone());
        }
        phase_a.push(sources.len());
        sources.push(s);
    }

    // Only Zero Hour loads a second folder, as `RTS_ZEROHOUR` in `Win32BIGFileSystem.cpp` shows.
    let fallback = match (&options.fallback, game) {
        (_, Reference::Generals) | (Fallback::None, _) => None,
        (Fallback::Dir(d), Reference::ZeroHour) => Some(d.clone()),
        (Fallback::Auto, Reference::ZeroHour) => install::generals_install_path_for_zh(),
    };
    // The new client takes the first folder that holds the whole Generals data: its own
    // `ZH_Generals`, the one in settings, the registry's, then Steam's (`GeneralsFolderOrder`).
    let generals_root = if client && game == Reference::ZeroHour {
        let own = install::find_file_nocase(&game_dir, "ZH_Generals")
            .unwrap_or_else(|| game_dir.join("ZH_Generals"));
        let steam = matches!(options.fallback, Fallback::Auto)
            .then(install::generals_steam_folder_for_zh)
            .flatten();
        let chosen = [Some(own.clone()), configured_generals, fallback, steam]
            .into_iter()
            .flatten()
            .find(|folder| generals_folder_rejection(folder, &game_dir).is_none());
        if chosen.as_ref() == Some(&own) {
            for p in sorted_bigs(&own) {
                let rel = relative(&game_dir, &p);
                if is_map_archive(&rel) {
                    continue;
                }
                phase_a.push(sources.len());
                sources.push(load_archive(game, SourceKind::GameArchive, &p, rel));
            }
            None
        } else {
            chosen
        }
    } else {
        fallback
    };
    if let Some(root) = &generals_root {
        let same = root
            .to_string_lossy()
            .trim_end_matches('\\')
            .eq_ignore_ascii_case(game_dir.to_string_lossy().trim_end_matches('\\'));
        if root.is_dir() && !same {
            for p in sorted_bigs(root) {
                if client && is_map_archive(&p.to_string_lossy()) {
                    continue;
                }
                if skip(&p) {
                    skipped.push(SkippedArchive {
                        path: p,
                        reason: "GeneralsOnline ignores Data\\INI\\INIZH.big copies".into(),
                    });
                    continue;
                }
                let label = format!("Generals folder: {}", relative(root, &p));
                phase_a.push(sources.len());
                sources.push(load_archive(
                    game,
                    SourceKind::GeneralsFallbackArchive,
                    &p,
                    label,
                ));
            }
        }
    }

    let mut patch = None;
    let mut patch_not_loaded = None;
    let go = user_data
        .as_deref()
        .map(|u| install::generals_online_info(&game_dir, u, options.pack_folder.as_deref()));
    if let Some(info) = &go
        && info.patch_exists
    {
        let s = load_archive(
            game,
            SourceKind::CommunityPatch,
            &info.patch_path,
            format!("community patch: {}", install::PATCH_FILE),
        );
        if info.patch_enabled && !options.disable_patch_arg {
            patch = Some(sources.len());
            sources.push(s);
        } else {
            patch_not_loaded = Some(sources.len());
            sources.push(s);
        }
    }

    let mut mods = Vec::new();
    if let Some(m) = &options.mod_path {
        // Relative `-mod` paths are under the user data folder, as `parseMod` in `CommandLine.cpp` does.
        let p = if m.is_absolute() {
            m.clone()
        } else {
            user_data.clone().unwrap_or_default().join(m)
        };
        let list = if p.is_dir() {
            sorted_bigs(&p)
        } else {
            vec![p.clone()]
        };
        for a in list {
            if p.is_dir() && skip(&a) {
                continue;
            }
            let label = format!(
                "-mod: {}",
                a.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            );
            mods.push(sources.len());
            sources.push(load_archive(game, SourceKind::ModArchive, &a, label));
        }
    }

    let (loose, case_duplicates, ro) = loose_source(game, &game_dir);
    read_only.extend(ro);
    let loose_id = sources.len();
    sources.push(loose);

    let mut setup = Setup {
        sources,
        phase_a,
        patch,
        mods,
        loose: Some(loose_id),
        game,
        data_exclude: DataExclude::default(),
    };
    if client {
        crate::inicheck::client::client_order(&mut setup);
        hide_excluded(&mut setup, &game_dir, &excludes);
    }
    Scan {
        setup,
        options,
        user_data,
        generals_root,
        go,
        skipped,
        patch_not_loaded,
        case_duplicates,
        read_only,
    }
}
