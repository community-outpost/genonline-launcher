//! Builds an engine [`Setup`] from the files on disk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;

use crate::inicheck::big;
use crate::inicheck::engine::{FileData, Setup, Source, SourceKind, is_crc_relevant_for};
use crate::inicheck::install::{self, GeneralsOnlineInfo};
use crate::inicheck::known_good::Reference;
use crate::inicheck::paths::{base_name, ends_with_nocase, normalize_key, relative, walk_files};

/// How the Generals fallback folder (the Zero Hour engine loads its archives) is chosen.
#[derive(Debug, Clone, Default)]
pub enum Fallback {
    /// Read the registry like the game does.
    #[default]
    Auto,
    None,
    Dir(PathBuf),
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub game_dir: PathBuf,
    /// `None`: detect from registry / Documents.
    pub user_data: Option<PathBuf>,
    pub fallback: Fallback,
    /// Simulated `-mod <path>` (file or folder).
    pub mod_path: Option<PathBuf>,
    /// Simulated `-disableCommunityDataPatch`.
    pub disable_patch_arg: bool,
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
    /// Archives the engine skips on purpose (GO: `Data\INI\INIZH.big`).
    pub skipped: Vec<SkippedArchive>,
    /// Source id of a community patch that exists but is not loaded
    /// (disabled in settings / argument). It is in `setup.sources` only.
    pub patch_not_loaded: Option<usize>,
    /// Loose INI files whose names differ only by case (one shadows the other).
    pub case_duplicates: Vec<(PathBuf, PathBuf)>,
    /// Read-only files among the contributing loose files / archives.
    pub read_only: Vec<PathBuf>,
}

fn load_archive(game: Reference, kind: SourceKind, path: &Path, label: String) -> Source {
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

/// `loadBigFilesFromDirectory(dir, "*.big")` listing: recursive and sorted
/// case-insensitively by path (FilenameList = set<AsciiString, less_than_nocase>).
fn sorted_bigs(dir: &Path) -> Vec<PathBuf> {
    let mut v = walk_files(dir, "big");
    v.sort_by_cached_key(|p| normalize_key(&relative(dir, p)));
    v
}

fn skip_in_go(path: &Path) -> bool {
    // Win32BIGFileSystem.cpp:252-258 (TheSuperHackers fix, ZH builds only).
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

pub fn scan(options: ScanOptions) -> Scan {
    let user_data = options.user_data.clone().or_else(install::user_data_dir);
    scan_with_user_data(options, user_data, Reference::ZeroHour)
}

/// The Zero Hour game folder as retail sees it: [`scan_retail_for`] with Zero Hour.
pub fn scan_retail(game_dir: &Path, fallback: Fallback) -> Scan {
    scan_retail_for(Reference::ZeroHour, game_dir, fallback)
}

/// The game folder as retail `game` sees it (the retail check, `retail`): its own archives and
/// loose files, plus the Generals folder `fallback` for Zero Hour. No user data folder is read, so
/// no GeneralsOnline community patch and no `-mod` archive. Generals reads its archives from the
/// game folder only (no registry fallback, `fallback` is ignored) and skips no `INIZH.big` copy.
pub fn scan_retail_for(game: Reference, game_dir: &Path, fallback: Fallback) -> Scan {
    let options = ScanOptions {
        game_dir: game_dir.to_path_buf(),
        user_data: None,
        fallback,
        mod_path: None,
        disable_patch_arg: false,
    };
    scan_with_user_data(options, None, game)
}

fn scan_with_user_data(options: ScanOptions, user_data: Option<PathBuf>, game: Reference) -> Scan {
    // The skip is a Zero Hour (TheSuperHackers) rule; retail Generals loads such a copy.
    let skip = |p: &Path| game == Reference::ZeroHour && skip_in_go(p);
    let game_dir = options.game_dir.clone();
    let mut sources: Vec<Source> = Vec::new();
    let mut phase_a = Vec::new();
    let mut skipped = Vec::new();
    let mut read_only = Vec::new();

    for p in sorted_bigs(&game_dir) {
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

    // Only Zero Hour loads a second folder (`RTS_ZEROHOUR` in Win32BIGFileSystem.cpp).
    let generals_root = match (&options.fallback, game) {
        (_, Reference::Generals) | (Fallback::None, _) => None,
        (Fallback::Dir(d), Reference::ZeroHour) => Some(d.clone()),
        (Fallback::Auto, Reference::ZeroHour) => install::generals_install_path_for_zh(),
    };
    if let Some(root) = &generals_root {
        let same = root
            .to_string_lossy()
            .trim_end_matches('\\')
            .eq_ignore_ascii_case(game_dir.to_string_lossy().trim_end_matches('\\'));
        if root.is_dir() && !same {
            for p in sorted_bigs(root) {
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
        .map(|u| install::generals_online_info(&game_dir, u));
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
        // CommandLine.cpp parseMod: relative paths are under the user data folder.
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

    Scan {
        setup: Setup {
            sources,
            phase_a,
            patch,
            mods,
            loose: Some(loose_id),
            game,
        },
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
