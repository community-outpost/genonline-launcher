//! Cleanup, once (PATCH_FORMAT 13.1 step 5, phase B3): the legacy Generals Online files in the
//! retail game folder are moved, never deleted, to `quarantine\<date>\<relative path>` below the
//! data root, once per game, and only after the caller says the v2 client launched successfully
//! once (until then the player can still fall back to the legacy client).
//!
//! The candidates are exactly the files the legacy install placed in the retail folder — listed
//! with root `install` by its `.generalsonline-files.json` ([`inventory`]) or matched by an
//! `install` rule of `delete_before_update` — and, of those, only the paths a v2 client or
//! official pack release of the target lists, never the retail `Data\Scripts\SkirmishScripts.scb`
//! and `MultiplayerScripts.scb`, never the legacy launcher executables (`GeneralsOnlineZH*.exe`,
//! `EAC_LaunchGeneralsOnline.exe`, whatever a release lists), never anything outside the retail
//! folder. Nothing is renamed in place: a file leaves the retail folder by one rename into the
//! quarantine (by a copy, a flush and then the delete of the source when the quarantine is on
//! another volume), or stays where it is. The move holds every folder on both ways open and moves
//! the file by handle ([`fsutil::move_held`]), so a link or junction swapped in after the checks,
//! in the retail folder or in the quarantine, is refused rather than followed.
//!
//! When the retail folder is not writable for this user ([`probe_folder`]) the move is one
//! elevated helper job ([`crate::updater::helper::Job::QuarantineLegacyFiles`]): the caller stages
//! the list ([`stage_request`]), adds the job to its administrator batch, and once the helper ran
//! records the result ([`finish_elevated`]). A declined prompt leaves the files and the record
//! untouched. One file failing never stops the others; every outcome is reported per file.
//!
//! `cleanup.json` holds, per game, the date, the retail folder, the moved files and the failed
//! ones; a game listed there is never cleaned up again.

use crate::{
    config::{DeleteRule, UpdaterSettings},
    fsutil::{self, HeldRoot},
    inventory,
    paths::AppPaths,
    updater::{
        inprocess::{Access, probe_folder},
        v2::{Target, V2Game, packs::release_files, store::guard, v2_checked_name, windows_key},
    },
};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

/// `<staging>\quarantine.json`: the elevated cleanup's request.
pub const REQUEST_FILE: &str = "quarantine.json";
/// `<staging>\quarantine-result.json`: what the elevated cleanup moved.
pub const RESULT_FILE: &str = "quarantine-result.json";
const REQUEST_LIMIT: u64 = 1024 * 1024;

/// The retail scripts Generals Online uses from the retail install (3.1): never moved.
const RETAIL_SCRIPTS: [&str; 2] = [
    "Data/Scripts/SkirmishScripts.scb",
    "Data/Scripts/MultiplayerScripts.scb",
];

/// One game's entry of `cleanup.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupRecord {
    /// `YYYY-MM-DD`, the quarantine folder's name.
    pub date: String,
    pub retail: PathBuf,
    /// Relative paths (`\`) moved to `quarantine\<date>\`.
    pub moved: Vec<String>,
    /// Relative paths that stayed, and why.
    #[serde(default)]
    pub failed: Vec<Failed>,
}

/// A file that could not be moved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub path: String,
    pub error: String,
}

/// What one quarantine run did, file by file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineResult {
    pub moved: Vec<String>,
    /// Listed but no longer there (nothing to move).
    #[serde(default)]
    pub absent: Vec<String>,
    #[serde(default)]
    pub failed: Vec<Failed>,
}

/// The elevated cleanup's request, staged as `<staging>\quarantine.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarantineRequest {
    /// `zerohour` or `generals`.
    pub game: String,
    pub retail: PathBuf,
    /// `YYYY-MM-DD`.
    pub date: String,
    /// Relative paths (`\`), each a candidate of [`candidates`].
    pub files: Vec<String>,
}

/// What [`run_cleanup`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CleanupOutcome {
    /// The v2 client has not launched successfully yet: nothing was touched.
    NotYet,
    /// `cleanup.json` already lists this game: nothing was touched.
    AlreadyDone(CleanupRecord),
    /// The retail folder needs administrator rights: stage this request ([`stage_request`]) and
    /// run [`crate::updater::helper::Job::QuarantineLegacyFiles`]. Nothing was touched yet.
    NeedsElevation(QuarantineRequest),
    /// Moved (or nothing to move); recorded in `cleanup.json`.
    Done(CleanupRecord),
}

/// What the caller supplies.
pub struct CleanupInput<'a> {
    /// The retail game folder of the target's game.
    pub retail: &'a Path,
    pub target: &'a Target,
    pub settings: &'a UpdaterSettings,
    /// The v2 client launched successfully at least once (S9). Launch tracking is the caller's.
    pub launched_once: bool,
    /// Names the quarantine folder.
    pub today: NaiveDate,
}

/// The legacy launcher executables: never moved, whatever a v2 release or the inventory lists.
const LEGACY_EXECUTABLES: [&str; 5] = [
    "GeneralsOnlineZH.exe",
    "GeneralsOnlineZH_30.exe",
    "GeneralsOnlineZH_60.exe",
    "GeneralsOnlineZH_TestEnvironment.exe",
    "EAC_LaunchGeneralsOnline.exe",
];

const LEGACY_EXECUTABLE_REFUSED: &str = "the legacy Generals Online executables are never moved";

/// True for a legacy launcher executable (by file name, compared like Windows).
fn is_legacy_executable(key: &str) -> bool {
    let name = key.rsplit('\\').next().unwrap_or(key);
    LEGACY_EXECUTABLES
        .iter()
        .any(|exe| windows_key(exe) == name)
}

/// `windows_key` of the retail scripts.
fn is_retail_script(key: &str) -> bool {
    RETAIL_SCRIPTS
        .iter()
        .any(|script| windows_key(script) == key)
}

/// The Windows names the legacy install placed in `retail` (root `install` only): its inventory
/// and the `delete_before_update` rules. `is_legacy(key)` for one relative path.
struct Legacy {
    inventory: BTreeSet<String>,
    rules: Vec<(String, bool)>,
}

impl Legacy {
    /// The inventory is read through the held retail folder, never by its path.
    fn read(retail: &HeldRoot, rules: &[DeleteRule]) -> Self {
        let inventory = inventory::load_held(retail)
            .map(|inventory| inventory.files)
            .unwrap_or_default()
            .into_iter()
            .filter(|file| file.root.eq_ignore_ascii_case(inventory::INSTALL_ROOT))
            .filter(|file| inventory::is_safe_relative_path(&file.path))
            .map(|file| windows_key(&file.path))
            .collect();
        let rules = rules
            .iter()
            .filter(|rule| rule.root.eq_ignore_ascii_case(inventory::INSTALL_ROOT))
            .filter(|rule| inventory::is_safe_relative_path(&rule.path))
            .map(|rule| (windows_key(&rule.path), rule.recursive))
            .collect();
        Self { inventory, rules }
    }

    fn lists(&self, key: &str) -> bool {
        !key.is_empty()
            && !is_retail_script(key)
            && !is_legacy_executable(key)
            && (self.inventory.contains(key)
                || self.rules.iter().any(|(rule, recursive)| {
                    rule == key
                        || (*recursive
                            && key
                                .strip_prefix(rule.as_str())
                                .is_some_and(|rest| rest.starts_with('\\')))
                }))
    }
}

/// A relative path's file below `retail`, when it is a plain file reached through no link.
fn plain_file(retail: &Path, relative: &str) -> io::Result<Option<PathBuf>> {
    let path = fsutil::resolve_below(retail, relative)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    guard(retail, &path)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(path)),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a plain file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The files the cleanup would move from `retail`: legacy files (inventory, `install` rules of
/// `delete_before_update`) that a v2 client or official pack release of `target` lists, present
/// as plain files, never the retail scripts. Relative paths with `\`, sorted.
pub fn candidates(retail: &Path, target: &Target, settings: &UpdaterSettings) -> Vec<String> {
    HeldRoot::open(retail, true)
        .map(|held| held_candidates(&held, target, settings))
        .unwrap_or_default()
}

/// [`candidates`] of the held retail folder.
fn held_candidates(retail: &HeldRoot, target: &Target, settings: &UpdaterSettings) -> Vec<String> {
    let legacy = Legacy::read(retail, &settings.delete_before_update);
    let packs = target.packs.iter().flat_map(release_files);
    let mut out = BTreeMap::new();
    for file in target.client.files.iter().chain(packs) {
        let Ok(name) = v2_checked_name(&file.path) else {
            continue;
        };
        let key = windows_key(&name);
        if legacy.lists(&key) && matches!(plain_file(retail.path(), &name), Ok(Some(_))) {
            out.entry(key).or_insert(name);
        }
    }
    out.into_values().collect()
}

/// Reads `cleanup.json` (missing or unusable: empty).
fn read_records(paths: &AppPaths) -> BTreeMap<String, CleanupRecord> {
    fsutil::read_limited(&paths.cleanup_record(), REQUEST_LIMIT)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The `cleanup.json` entry of `game`, if the cleanup ran for it.
pub fn record(paths: &AppPaths, game: V2Game) -> Option<CleanupRecord> {
    read_records(paths).remove(game.machine_name())
}

fn write_record(paths: &AppPaths, game: V2Game, record: &CleanupRecord) -> io::Result<()> {
    let mut records = read_records(paths);
    records.insert(game.machine_name().to_owned(), record.clone());
    let json = serde_json::to_vec_pretty(&records).map_err(io::Error::other)?;
    let path = paths.cleanup_record();
    guard(paths.local_root(), &path)?;
    fsutil::atomic_write(&path, &json)
}

fn date_name(today: NaiveDate) -> String {
    today.format("%Y-%m-%d").to_string()
}

/// The cleanup of 13.1 step 5 for the target's game: nothing before the v2 client launched once
/// or after it already ran; otherwise moves the [`candidates`] here when the retail folder is
/// writable, or asks for the elevated helper job. The record is written only after a move ran.
pub fn run_cleanup(paths: &AppPaths, input: &CleanupInput<'_>) -> io::Result<CleanupOutcome> {
    let game = input.target.pointer.game;
    if let Some(done) = record(paths, game) {
        return Ok(CleanupOutcome::AlreadyDone(done));
    }
    if !input.launched_once {
        return Ok(CleanupOutcome::NotYet);
    }
    let date = date_name(input.today);
    // Opened once for the run: the candidates and the moves all go through this handle. The
    // player's own run may follow a game folder that is a junction.
    let held = HeldRoot::open(input.retail, true).ok();
    let files = held
        .as_ref()
        .map(|held| held_candidates(held, input.target, input.settings))
        .unwrap_or_default();
    if !files.is_empty() && probe_folder(input.retail) != Access::Writable {
        return Ok(CleanupOutcome::NeedsElevation(QuarantineRequest {
            game: game.machine_name().to_owned(),
            retail: input.retail.to_path_buf(),
            date,
            files,
        }));
    }
    let destination = paths.quarantine().join(&date);
    let result = match &held {
        Some(held) => quarantine_held(
            held,
            &files,
            paths.local_root(),
            &destination,
            &Hooks::default(),
        ),
        None => QuarantineResult::default(),
    };
    let done = CleanupRecord {
        date,
        retail: input.retail.to_path_buf(),
        moved: result.moved,
        failed: result.failed,
    };
    write_record(paths, game, &done)?;
    Ok(CleanupOutcome::Done(done))
}

/// Writes `<staging>\quarantine.json` for the elevated job.
pub fn stage_request(staging: &Path, request: &QuarantineRequest) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(request).map_err(io::Error::other)?;
    fsutil::atomic_write(&staging.join(REQUEST_FILE), &json)
}

/// After the helper ran: records its `<staging>\quarantine-result.json` in `cleanup.json`.
/// `None` (nothing recorded) when the helper did not run or wrote no result, as after a
/// declined prompt.
pub fn finish_elevated(
    paths: &AppPaths,
    staging: &Path,
    request: &QuarantineRequest,
) -> io::Result<Option<CleanupRecord>> {
    let Some(game) = V2Game::parse(&request.game) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unknown game {:?}", request.game),
        ));
    };
    let result: QuarantineResult =
        match fsutil::read_limited(&staging.join(RESULT_FILE), REQUEST_LIMIT) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
    let done = CleanupRecord {
        date: request.date.clone(),
        retail: request.retail.clone(),
        moved: result.moved,
        failed: result.failed,
    };
    write_record(paths, game, &done)?;
    Ok(Some(done))
}

/// The elevated job's side: reads the staged request, checks it and moves its files, then writes
/// `<staging>\quarantine-result.json`. `allowed(retail, game)` says whether the folder is one the
/// helper may change (the machine's records of that game, or a folder in the `--data-dir`
/// sandbox); every file is checked again to be a legacy file of that folder (inventory or
/// `delete_before_update`, never the retail scripts). The bound to the v2 lists was applied by
/// the launcher that staged it; the helper cannot re-derive the target. The folder is then held
/// ([`HeldRoot`]) and `renamable` is asked about the held folder
/// ([`fsutil::renamable_by_non_admins`] in the helper): a folder users without administrator
/// rights can rename, or one whose security cannot be read, is refused before its inventory is
/// read and nothing moves.
pub fn apply_staged(
    staging: &Path,
    paths: &AppPaths,
    settings: &UpdaterSettings,
    allowed: &dyn Fn(&Path, V2Game) -> bool,
    renamable: &dyn Fn(&HeldRoot) -> io::Result<bool>,
) -> Result<QuarantineResult, String> {
    let bytes = fsutil::read_limited(&staging.join(REQUEST_FILE), REQUEST_LIMIT)
        .map_err(|error| format!("The quarantine list cannot be read: {error}"))?;
    let request: QuarantineRequest = serde_json::from_slice(&bytes)
        .map_err(|error| format!("The quarantine list is invalid: {error}"))?;
    let game =
        V2Game::parse(&request.game).ok_or_else(|| format!("Unknown game {:?}", request.game))?;
    if NaiveDate::parse_from_str(&request.date, "%Y-%m-%d").is_err() {
        return Err(format!("{:?} is not a date", request.date));
    }
    let retail = std::path::absolute(&request.retail).map_err(|error| error.to_string())?;
    if !allowed(&retail, game) {
        return Err(format!(
            "{} is not a {} folder the helper may change",
            retail.display(),
            game.machine_name()
        ));
    }
    // Opened once, and refused if the folder itself is a link or junction: the held folder is the
    // one at the recorded path, it cannot be renamed or replaced while held, and the inventory
    // and every move go through it.
    let held = HeldRoot::open(&retail, false)
        .map_err(|error| format!("{} cannot be opened safely: {error}", retail.display()))?;
    // The machine records hold no folder identity: a folder users without administrator rights
    // can rename (or one above it) could have been swapped for one of theirs at the recorded
    // path before it was held. Such a folder is the player's own to clean, unelevated.
    match renamable(&held) {
        Ok(false) => {}
        Ok(true) => {
            return Err(format!(
                "{} can be renamed by users without administrator rights; its legacy files are \
                 left in place",
                retail.display()
            ));
        }
        Err(error) => {
            return Err(format!(
                "{} cannot be checked to be administrator-only: {error}; its legacy files are \
                 left in place",
                retail.display()
            ));
        }
    }
    let legacy = Legacy::read(&held, &settings.delete_before_update);
    let mut result = QuarantineResult::default();
    let mut files = Vec::with_capacity(request.files.len());
    for file in &request.files {
        match v2_checked_name(file) {
            Ok(name) if is_legacy_executable(&windows_key(&name)) => result.failed.push(Failed {
                path: file.clone(),
                error: LEGACY_EXECUTABLE_REFUSED.to_owned(),
            }),
            Ok(name) if legacy.lists(&windows_key(&name)) => files.push(name),
            _ => result.failed.push(Failed {
                path: file.clone(),
                error: "not a legacy Generals Online file of this folder".to_owned(),
            }),
        }
    }
    let destination = paths.quarantine().join(&request.date);
    let moved = quarantine_held(
        &held,
        &files,
        paths.local_root(),
        &destination,
        &Hooks::default(),
    );
    result.moved = moved.moved;
    result.absent = moved.absent;
    result.failed.extend(moved.failed);
    let json = serde_json::to_vec_pretty(&result).map_err(|error| error.to_string())?;
    fsutil::atomic_write(&staging.join(RESULT_FILE), &json)
        .map_err(|error| format!("The quarantine result cannot be written: {error}"))?;
    Ok(result)
}

/// Moves each of `files` (relative to `retail`) to `destination\<relative path>`, below the data
/// root `local_root`. One file failing never stops the others.
pub fn quarantine(
    retail: &Path,
    files: &[String],
    local_root: &Path,
    destination: &Path,
) -> QuarantineResult {
    quarantine_with(retail, files, local_root, destination, &Hooks::default())
}

/// Test seams of [`quarantine_with`].
#[derive(Default)]
pub(crate) struct Hooks<'a> {
    /// Runs after a file's checks, right before it is moved (tests swap a link in here).
    pub before_move: Option<&'a dyn Fn(&str)>,
    /// Moves as if the quarantine were on another volume (copy, flush, delete).
    pub cross_volume: bool,
}

/// [`quarantine`] with test seams: the retail folder is opened once ([`HeldRoot`]) and held for
/// the whole run; when it cannot be opened every file fails.
pub(crate) fn quarantine_with(
    retail: &Path,
    files: &[String],
    local_root: &Path,
    destination: &Path,
    hooks: &Hooks<'_>,
) -> QuarantineResult {
    match HeldRoot::open(retail, true) {
        Ok(held) => quarantine_held(&held, files, local_root, destination, hooks),
        Err(error) => QuarantineResult {
            failed: files
                .iter()
                .map(|file| Failed {
                    path: file.clone(),
                    error: error.to_string(),
                })
                .collect(),
            ..QuarantineResult::default()
        },
    }
}

/// The moves of one run, all below the held retail folder.
fn quarantine_held(
    retail: &HeldRoot,
    files: &[String],
    local_root: &Path,
    destination: &Path,
    hooks: &Hooks<'_>,
) -> QuarantineResult {
    let mut result = QuarantineResult::default();
    for file in files {
        match move_one(retail, file, local_root, destination, hooks) {
            Ok(Some(name)) => result.moved.push(name),
            Ok(None) => result.absent.push(file.clone()),
            Err(error) => result.failed.push(Failed {
                path: file.clone(),
                error: error.to_string(),
            }),
        }
    }
    result
}

fn refused(why: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why.to_string())
}

/// One file: the checks by path (a plain legacy file below `retail`, a free place below the
/// quarantine), then the move relative to the held retail folder with every folder on both ways
/// held open ([`fsutil::move_held`]), so a link swapped in after the checks is refused, never
/// followed.
fn move_one(
    retail: &HeldRoot,
    file: &str,
    local_root: &Path,
    destination: &Path,
    hooks: &Hooks<'_>,
) -> io::Result<Option<String>> {
    let name = v2_checked_name(file).map_err(refused)?;
    let key = windows_key(&name);
    if is_retail_script(&key) {
        return Err(refused("the retail scripts are never moved"));
    }
    if is_legacy_executable(&key) {
        return Err(refused(LEGACY_EXECUTABLE_REFUSED));
    }
    if plain_file(retail.path(), &name)?.is_none() {
        return Ok(None);
    }
    let target = fsutil::resolve_below(destination, &name).map_err(refused)?;
    guard(local_root, &target)?;
    if fs::symlink_metadata(&target).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is already in the quarantine", target.display()),
        ));
    }
    let below_root = target
        .strip_prefix(fsutil::normalize_lexical(local_root))
        .map_err(|_| refused(fsutil::PathError::Escapes))?;
    if let Some(before_move) = hooks.before_move {
        before_move(&name);
    }
    fsutil::move_held(
        retail,
        Path::new(&name),
        local_root,
        below_root,
        hooks.cross_volume,
    )?;
    Ok(Some(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    // `super::super` is the module that holds both `adopt` and `cleanup`.
    use super::super::adopt::tests::{snapshot, target, write};
    use crate::updater::v2::store_tests::Sandbox;

    /// The helper's check, as for a folder only administrators can rename.
    fn not_renamable(_: &HeldRoot) -> io::Result<bool> {
        Ok(false)
    }

    const INVENTORY: &str = r#"{"files":[
        {"root":"install","path":"genonline_zerohour.exe"},
        {"root":"install","path":"plugins/genonline_eos/x.dll"},
        {"root":"install","path":"Data/Scripts/SkirmishScripts.scb"},
        {"root":"install","path":"Data/INI/legacy-only.ini"},
        {"root":"documents","path":"Data/INI/go.ini"},
        {"root":"install","path":"../escape.txt"}
    ]}"#;

    struct Fixture {
        sandbox: Sandbox,
        retail: PathBuf,
        target: Target,
        settings: UpdaterSettings,
    }

    /// A retail folder holding a legacy install: listed by its inventory, by
    /// `delete_before_update` (`GeneralsOnlineGameData\**`), unlisted, and the retail scripts
    /// (which a pack also lists).
    fn fixture() -> Fixture {
        let sandbox = Sandbox::new();
        let retail = sandbox.dir.path().join("retail");
        let target = target(
            &[
                ("genonline_zerohour.exe", b"exe"),
                ("plugins/genonline_eos/x.dll", b"dll"),
            ],
            &[
                ("GeneralsOnlineGameData/500_go.big", b"big"),
                ("Data/Scripts/SkirmishScripts.scb", b"scb"),
                ("Data/Scripts/MultiplayerScripts.scb", b"scb2"),
                ("Data/INI/go.ini", b"ini"),
                ("Data/INI/not-there.ini", b"absent"),
            ],
        );
        for (path, data) in [
            ("genonline_zerohour.exe", &b"legacy exe"[..]),
            (r"plugins\genonline_eos\x.dll", b"legacy dll"),
            (r"GeneralsOnlineGameData\500_go.big", b"legacy big"),
            (r"Data\Scripts\SkirmishScripts.scb", b"retail scb"),
            (r"Data\Scripts\MultiplayerScripts.scb", b"retail scb2"),
            (r"Data\INI\go.ini", b"documents-root entry only"),
            (r"Data\INI\legacy-only.ini", b"not a v2 file"),
            ("GeneralsOnlineZH_60.exe", b"legacy launcher exe"),
            ("game.dat", b"retail"),
        ] {
            write(&retail.join(path), data);
        }
        fs::write(retail.join(inventory::FILE_NAME), INVENTORY).unwrap();
        let mut settings = UpdaterSettings::load_validated().unwrap();
        settings.delete_before_update = vec![
            DeleteRule {
                root: "install".into(),
                path: "GeneralsOnlineGameData".into(),
                recursive: true,
            },
            DeleteRule {
                root: "install".into(),
                path: "GeneralsOnlineZH_60.exe".into(),
                recursive: false,
            },
        ];
        Fixture {
            sandbox,
            retail,
            target,
            settings,
        }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 17).unwrap()
    }

    fn input(f: &Fixture, launched_once: bool) -> CleanupInput<'_> {
        CleanupInput {
            retail: &f.retail,
            target: &f.target,
            settings: &f.settings,
            launched_once,
            today: today(),
        }
    }

    const MOVED: [&str; 3] = [
        r"GeneralsOnlineGameData\500_go.big",
        "genonline_zerohour.exe",
        r"plugins\genonline_eos\x.dll",
    ];

    #[test]
    fn only_legacy_files_a_v2_release_lists_are_moved_never_the_scripts() {
        let f = fixture();
        assert_eq!(candidates(&f.retail, &f.target, &f.settings), MOVED);

        let outcome = run_cleanup(&f.sandbox.paths, &input(&f, true)).unwrap();
        let CleanupOutcome::Done(done) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(done.moved, MOVED, "{done:?}");
        assert!(done.failed.is_empty());
        let quarantine = f.sandbox.paths.quarantine().join("2026-11-17");
        for path in MOVED {
            assert!(
                !f.retail.join(path).exists(),
                "{path} left the retail folder"
            );
            assert!(
                quarantine.join(path).is_file(),
                "{path} is in the quarantine"
            );
        }
        assert_eq!(
            fs::read(quarantine.join("genonline_zerohour.exe")).unwrap(),
            b"legacy exe"
        );
        for kept in [
            r"Data\Scripts\SkirmishScripts.scb",
            r"Data\Scripts\MultiplayerScripts.scb",
            r"Data\INI\go.ini",
            r"Data\INI\legacy-only.ini",
            "GeneralsOnlineZH_60.exe",
            "game.dat",
            inventory::FILE_NAME,
        ] {
            assert!(f.retail.join(kept).is_file(), "{kept} stays");
        }
    }

    #[test]
    fn a_move_to_another_volume_copies_flushes_then_deletes_the_source() {
        let f = fixture();
        let destination = f.sandbox.paths.quarantine().join("2026-11-17");
        let files: Vec<String> = MOVED.iter().map(|s| s.to_string()).collect();
        let result = quarantine_with(
            &f.retail,
            &files,
            f.sandbox.paths.local_root(),
            &destination,
            &Hooks {
                cross_volume: true,
                ..Hooks::default()
            },
        );
        assert_eq!(result.moved, MOVED);
        for path in MOVED {
            assert!(!f.retail.join(path).exists());
            assert!(destination.join(path).is_file());
        }
        assert_eq!(
            fs::read(destination.join(r"GeneralsOnlineGameData\500_go.big")).unwrap(),
            b"legacy big"
        );
    }

    #[test]
    fn the_cleanup_runs_once() {
        let f = fixture();
        let CleanupOutcome::Done(first) = run_cleanup(&f.sandbox.paths, &input(&f, true)).unwrap()
        else {
            panic!("the first run moves");
        };
        assert_eq!(
            record(&f.sandbox.paths, V2Game::ZeroHour),
            Some(first.clone())
        );
        assert_eq!(record(&f.sandbox.paths, V2Game::Generals), None);
        // A file listed again later is never moved: the cleanup already ran.
        write(&f.retail.join("genonline_zerohour.exe"), b"again");
        assert_eq!(
            run_cleanup(&f.sandbox.paths, &input(&f, true)).unwrap(),
            CleanupOutcome::AlreadyDone(first)
        );
        assert!(f.retail.join("genonline_zerohour.exe").is_file());
    }

    #[test]
    fn nothing_happens_before_the_v2_client_launched_once() {
        let f = fixture();
        let before = snapshot(&f.retail);
        assert_eq!(
            run_cleanup(&f.sandbox.paths, &input(&f, false)).unwrap(),
            CleanupOutcome::NotYet
        );
        assert_eq!(snapshot(&f.retail), before);
        assert!(!f.sandbox.paths.cleanup_record().exists());
        assert!(!f.sandbox.paths.quarantine().exists());
    }

    #[test]
    fn one_file_failing_never_stops_the_others() {
        let f = fixture();
        // Already in the quarantine: that one fails, the others move.
        let destination = f.sandbox.paths.quarantine().join("2026-11-17");
        write(&destination.join("genonline_zerohour.exe"), b"earlier");
        let mut files: Vec<String> = MOVED.iter().map(|s| s.to_string()).collect();
        files.push(r"Data\Scripts\SkirmishScripts.scb".into());
        files.push(r"Data\INI\not-there.ini".into());
        let result = quarantine(
            &f.retail,
            &files,
            f.sandbox.paths.local_root(),
            &destination,
        );
        assert_eq!(
            result.moved,
            [
                r"GeneralsOnlineGameData\500_go.big",
                r"plugins\genonline_eos\x.dll"
            ]
        );
        assert_eq!(result.absent, [r"Data\INI\not-there.ini"]);
        let failed: Vec<&str> = result.failed.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            failed,
            [
                "genonline_zerohour.exe",
                r"Data\Scripts\SkirmishScripts.scb"
            ]
        );
        assert!(f.retail.join("genonline_zerohour.exe").is_file());
        assert!(f.retail.join(r"Data\Scripts\SkirmishScripts.scb").is_file());
        assert_eq!(
            fs::read(destination.join("genonline_zerohour.exe")).unwrap(),
            b"earlier"
        );
    }

    #[test]
    fn a_junction_below_the_retail_folder_is_never_followed() {
        let f = fixture();
        let outside = f.sandbox.dir.path().join("outside");
        write(&outside.join("x.dll"), b"outside");
        let plugin = f.retail.join(r"plugins\genonline_eos");
        fs::remove_dir_all(&plugin).unwrap();
        make_junction(&plugin, &outside);
        assert!(
            !candidates(&f.retail, &f.target, &f.settings)
                .contains(&r"plugins\genonline_eos\x.dll".to_owned())
        );
        let destination = f.sandbox.paths.quarantine().join("d");
        let result = quarantine(
            &f.retail,
            &[r"plugins\genonline_eos\x.dll".into()],
            f.sandbox.paths.local_root(),
            &destination,
        );
        assert_eq!(result.failed.len(), 1);
        assert!(outside.join("x.dll").is_file());
    }

    #[test]
    fn the_elevated_request_is_staged_and_a_decline_records_nothing() {
        let f = fixture();
        let request = QuarantineRequest {
            game: "zerohour".into(),
            retail: f.retail.clone(),
            date: "2026-11-17".into(),
            files: candidates(&f.retail, &f.target, &f.settings),
        };
        let staging = f.sandbox.dir.path().join("staging");
        fs::create_dir_all(&staging).unwrap();
        stage_request(&staging, &request).unwrap();
        // Declined: the helper never ran, so there is no result to record.
        assert_eq!(
            finish_elevated(&f.sandbox.paths, &staging, &request).unwrap(),
            None
        );
        assert_eq!(record(&f.sandbox.paths, V2Game::ZeroHour), None);
        for path in MOVED {
            assert!(f.retail.join(path).is_file());
        }

        // The helper's side, then the launcher records it.
        let allowed = |folder: &Path, game: V2Game| {
            game == V2Game::ZeroHour && fsutil::is_within_or_equal(&f.retail, folder)
        };
        let mut tampered = request.clone();
        tampered.files.push("game.dat".into());
        tampered
            .files
            .push(r"Data\Scripts\SkirmishScripts.scb".into());
        stage_request(&staging, &tampered).unwrap();
        let result = apply_staged(
            &staging,
            &f.sandbox.paths,
            &f.settings,
            &allowed,
            &not_renamable,
        )
        .unwrap();
        assert_eq!(result.moved, MOVED);
        assert_eq!(result.failed.len(), 2, "{result:?}");
        assert!(f.retail.join("game.dat").is_file());
        let done = finish_elevated(&f.sandbox.paths, &staging, &request)
            .unwrap()
            .unwrap();
        assert_eq!(done.moved, MOVED);
        assert_eq!(record(&f.sandbox.paths, V2Game::ZeroHour), Some(done));

        // A folder the helper may not change is refused before anything moves.
        let refuse = |_: &Path, _: V2Game| false;
        assert!(
            apply_staged(
                &staging,
                &f.sandbox.paths,
                &f.settings,
                &refuse,
                &not_renamable
            )
            .is_err()
        );
    }

    // ---- B1: a link swapped in between the checks and the move ----------------------------

    /// Makes the junction `link` to `to`. A test that needs one fails, never passes silently,
    /// when `mklink /J` is unavailable (junctions need no privilege on NTFS).
    fn make_junction(link: &Path, to: &Path) {
        assert!(
            crate::updater::v2::store_tests::junction(link, to),
            "mklink /J {} {} failed: this test needs a junction",
            link.display(),
            to.display()
        );
    }

    /// Replaces the folder `link` by a junction to `to`; true once the junction is in place.
    fn swap_for_junction(link: &Path, to: &Path) -> bool {
        fs::remove_dir_all(link).unwrap();
        make_junction(link, to);
        true
    }

    fn failed_paths(result: &QuarantineResult) -> Vec<&str> {
        result.failed.iter().map(|f| f.path.as_str()).collect()
    }

    #[test]
    fn a_source_folder_swapped_for_a_junction_before_the_move_is_never_followed() {
        let f = fixture();
        let outside = f.sandbox.dir.path().join("protected");
        write(&outside.join("victim.sys"), b"protected");
        write(
            &f.retail.join(r"GeneralsOnlineGameData\victim.sys"),
            b"legacy",
        );
        let data = f.retail.join("GeneralsOnlineGameData");
        let swapped = std::cell::Cell::new(None);
        let retail_after_swap = std::cell::RefCell::new(Vec::new());
        let swap = |_: &str| {
            swapped.set(Some(swap_for_junction(&data, &outside)));
            *retail_after_swap.borrow_mut() = snapshot(&f.retail);
        };
        let outside_before = snapshot(&outside);
        let destination = f.sandbox.paths.quarantine().join("2026-11-17");
        let result = quarantine_with(
            &f.retail,
            &[r"GeneralsOnlineGameData\victim.sys".into()],
            f.sandbox.paths.local_root(),
            &destination,
            &Hooks {
                before_move: Some(&swap),
                ..Hooks::default()
            },
        );
        assert_eq!(swapped.get(), Some(true), "the swap ran");
        assert!(result.moved.is_empty(), "{result:?}");
        assert_eq!(
            failed_paths(&result),
            [r"GeneralsOnlineGameData\victim.sys"]
        );
        assert_eq!(snapshot(&outside), outside_before);
        assert_eq!(snapshot(&f.retail), *retail_after_swap.borrow());
        assert!(
            !destination
                .join(r"GeneralsOnlineGameData\victim.sys")
                .exists()
        );
    }

    #[test]
    fn a_quarantine_folder_swapped_for_a_junction_is_refused_and_nothing_is_written_through_it() {
        for cross_volume in [false, true] {
            let f = fixture();
            let outside = f.sandbox.dir.path().join("protected");
            fs::create_dir_all(&outside).unwrap();
            let destination = f.sandbox.paths.quarantine().join("2026-11-17");
            let folder = destination.join("GeneralsOnlineGameData");
            fs::create_dir_all(&folder).unwrap();
            let swapped = std::cell::Cell::new(None);
            let swap = |_: &str| swapped.set(Some(swap_for_junction(&folder, &outside)));
            let retail_before = snapshot(&f.retail);
            let result = quarantine_with(
                &f.retail,
                &[r"GeneralsOnlineGameData\500_go.big".into()],
                f.sandbox.paths.local_root(),
                &destination,
                &Hooks {
                    before_move: Some(&swap),
                    cross_volume,
                },
            );
            assert_eq!(swapped.get(), Some(true), "the swap ran");
            assert!(result.moved.is_empty(), "{result:?}");
            assert_eq!(
                failed_paths(&result),
                [r"GeneralsOnlineGameData\500_go.big"]
            );
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
            assert_eq!(snapshot(&f.retail), retail_before);
        }
    }

    /// P7: the retail folder itself renamed aside and replaced by a junction to an outside folder
    /// between the checks and the move. The retail folder is held for the whole run, so it
    /// cannot be renamed; only its own file moves, never the outside one.
    #[test]
    fn the_retail_folder_swapped_for_a_junction_during_the_run_is_never_followed() {
        for cross_volume in [false, true] {
            let f = fixture();
            let outside = f.sandbox.dir.path().join("protected");
            write(
                &outside.join(r"GeneralsOnlineGameData\victim.sys"),
                b"protected",
            );
            write(
                &f.retail.join(r"GeneralsOnlineGameData\victim.sys"),
                b"legacy",
            );
            let aside = f.sandbox.dir.path().join("retail-aside");
            let renamed = std::cell::RefCell::new(None);
            let swap = |_: &str| {
                let outcome = fs::rename(&f.retail, &aside);
                if outcome.is_ok() {
                    make_junction(&f.retail, &outside);
                }
                *renamed.borrow_mut() = Some(outcome.is_ok());
            };
            let outside_before = snapshot(&outside);
            let destination = f.sandbox.paths.quarantine().join("2026-11-17");
            let result = quarantine_with(
                &f.retail,
                &[r"GeneralsOnlineGameData\victim.sys".into()],
                f.sandbox.paths.local_root(),
                &destination,
                &Hooks {
                    before_move: Some(&swap),
                    cross_volume,
                },
            );
            assert_eq!(snapshot(&outside), outside_before, "{result:?}");
            assert_eq!(
                *renamed.borrow(),
                Some(false),
                "the held retail folder cannot be renamed"
            );
            assert_eq!(result.moved, [r"GeneralsOnlineGameData\victim.sys"]);
            assert_eq!(
                fs::read(destination.join(r"GeneralsOnlineGameData\victim.sys")).unwrap(),
                b"legacy"
            );
        }
    }

    /// The elevated helper refuses a retail folder that is itself a link or junction: it cannot
    /// tell where the recorded name pointed before, so it moves nothing and reads no inventory.
    #[test]
    fn the_helper_refuses_a_retail_folder_that_is_a_junction() {
        let f = fixture();
        let link = f.sandbox.dir.path().join("retail-link");
        make_junction(&link, &f.retail);
        let request = QuarantineRequest {
            game: "zerohour".into(),
            retail: link.clone(),
            date: "2026-11-17".into(),
            files: MOVED.iter().map(|s| s.to_string()).collect(),
        };
        let staging = f.sandbox.dir.path().join("staging");
        fs::create_dir_all(&staging).unwrap();
        stage_request(&staging, &request).unwrap();
        let before = snapshot(&f.retail);
        let allowed = |_: &Path, _: V2Game| true;
        let error = apply_staged(
            &staging,
            &f.sandbox.paths,
            &f.settings,
            &allowed,
            &not_renamable,
        )
        .unwrap_err();
        assert!(error.contains("cannot be opened safely"), "{error}");
        assert_eq!(snapshot(&f.retail), before);
        assert!(!f.sandbox.paths.quarantine().exists());
    }

    // ---- N4: a retail folder users without administrator rights can rename ---------------

    /// The staged request for the fixture's legacy files.
    fn staged_request(f: &Fixture) -> PathBuf {
        let request = QuarantineRequest {
            game: "zerohour".into(),
            retail: f.retail.clone(),
            date: "2026-11-17".into(),
            files: MOVED.iter().map(|s| s.to_string()).collect(),
        };
        let staging = f.sandbox.dir.path().join("staging");
        fs::create_dir_all(&staging).unwrap();
        stage_request(&staging, &request).unwrap();
        staging
    }

    #[test]
    fn the_helper_refuses_a_retail_folder_users_without_administrator_rights_can_rename() {
        let f = fixture();
        let staging = staged_request(&f);
        let before = snapshot(&f.retail);
        let allowed = |folder: &Path, _: V2Game| fsutil::is_within_or_equal(&f.retail, folder);
        let asked = std::cell::Cell::new(0);
        let renamable = |held: &HeldRoot| {
            asked.set(asked.get() + 1);
            assert_eq!(held.path(), f.retail);
            Ok(true)
        };
        let error = apply_staged(
            &staging,
            &f.sandbox.paths,
            &f.settings,
            &allowed,
            &renamable,
        )
        .unwrap_err();
        assert_eq!(asked.get(), 1);
        assert_eq!(
            error,
            format!(
                "{} can be renamed by users without administrator rights; its legacy files are \
                 left in place",
                f.retail.display()
            )
        );
        assert_eq!(snapshot(&f.retail), before);
        assert!(!f.sandbox.paths.quarantine().exists());
        assert!(!staging.join(RESULT_FILE).exists());

        // A folder whose security cannot be read is refused the same way.
        let unreadable = |_: &HeldRoot| Err(io::Error::from(io::ErrorKind::PermissionDenied));
        let error = apply_staged(
            &staging,
            &f.sandbox.paths,
            &f.settings,
            &allowed,
            &unreadable,
        )
        .unwrap_err();
        assert!(error.contains("left in place"), "{error}");
        assert_eq!(snapshot(&f.retail), before);
        assert!(!f.sandbox.paths.quarantine().exists());

        // A folder the helper may not change is refused before it is even checked.
        let refuse = |_: &Path, _: V2Game| false;
        asked.set(0);
        assert!(
            apply_staged(&staging, &f.sandbox.paths, &f.settings, &refuse, &renamable).is_err()
        );
        assert_eq!(asked.get(), 0);
    }

    #[test]
    fn the_helper_moves_the_legacy_files_of_an_administrator_only_retail_folder() {
        let f = fixture();
        let staging = staged_request(&f);
        let allowed = |folder: &Path, _: V2Game| fsutil::is_within_or_equal(&f.retail, folder);
        let result = apply_staged(
            &staging,
            &f.sandbox.paths,
            &f.settings,
            &allowed,
            &not_renamable,
        )
        .unwrap();
        assert_eq!(result.moved, MOVED);
        assert!(result.failed.is_empty(), "{result:?}");
        assert!(staging.join(RESULT_FILE).is_file());
    }

    /// The real check refuses the fixture's temp folder, which the user owns.
    #[cfg(windows)]
    #[test]
    fn the_real_check_refuses_a_retail_folder_in_the_users_temp_folder() {
        let f = fixture();
        let staging = staged_request(&f);
        let before = snapshot(&f.retail);
        let allowed = |folder: &Path, _: V2Game| fsutil::is_within_or_equal(&f.retail, folder);
        let error = apply_staged(
            &staging,
            &f.sandbox.paths,
            &f.settings,
            &allowed,
            &fsutil::renamable_by_non_admins,
        )
        .unwrap_err();
        assert!(error.contains("can be renamed by users"), "{error}");
        assert_eq!(snapshot(&f.retail), before);
    }

    // ---- A2: the legacy executables are never moved ---------------------------------------

    /// The legacy executables in another case than [`LEGACY_EXECUTABLES`], as a release or a
    /// request could spell them.
    const EXES: [&str; 5] = [
        "generalsonlinezh.EXE",
        "GeneralsOnlineZH_30.exe",
        "GENERALSONLINEZH_60.exe",
        "GeneralsOnlineZH_TestEnvironment.exe",
        "eac_launchgeneralsonline.exe",
    ];

    /// The fixture with the legacy executables present and listed by `delete_before_update`.
    fn fixture_with_exes() -> Fixture {
        let mut f = fixture();
        for exe in LEGACY_EXECUTABLES {
            write(&f.retail.join(exe), b"legacy launcher exe");
            f.settings.delete_before_update.push(DeleteRule {
                root: "install".into(),
                path: exe.into(),
                recursive: false,
            });
        }
        f
    }

    #[test]
    fn the_legacy_executables_are_never_candidates_whatever_a_release_lists() {
        let mut f = fixture_with_exes();
        let listed: Vec<(&str, &[u8])> = EXES.iter().map(|exe| (*exe, &b"exe"[..])).collect();
        f.target = target(&listed, &[]);
        assert_eq!(
            candidates(&f.retail, &f.target, &f.settings),
            Vec::<String>::new()
        );
        let CleanupOutcome::Done(done) = run_cleanup(&f.sandbox.paths, &input(&f, true)).unwrap()
        else {
            panic!("nothing to move is done");
        };
        assert!(done.moved.is_empty(), "{done:?}");
        for exe in LEGACY_EXECUTABLES {
            assert!(f.retail.join(exe).is_file(), "{exe} stays");
        }
    }

    #[test]
    fn the_helper_never_moves_the_legacy_executables_whatever_the_request_lists() {
        let f = fixture_with_exes();
        let mut files: Vec<String> = EXES.iter().map(|exe| exe.to_string()).collect();
        files.extend(MOVED.iter().map(|s| s.to_string()));
        let request = QuarantineRequest {
            game: "zerohour".into(),
            retail: f.retail.clone(),
            date: "2026-11-17".into(),
            files,
        };
        let staging = f.sandbox.dir.path().join("staging");
        fs::create_dir_all(&staging).unwrap();
        stage_request(&staging, &request).unwrap();
        let allowed = |folder: &Path, _: V2Game| fsutil::is_within_or_equal(&f.retail, folder);
        let result = apply_staged(
            &staging,
            &f.sandbox.paths,
            &f.settings,
            &allowed,
            &not_renamable,
        )
        .unwrap();
        assert_eq!(result.moved, MOVED);
        assert_eq!(failed_paths(&result), EXES);
        for exe in LEGACY_EXECUTABLES {
            assert!(f.retail.join(exe).is_file(), "{exe} stays");
        }
    }
}
