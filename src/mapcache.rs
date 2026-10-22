//! Map cache repair (porting spec 9.1, `MapCacheRepairService`).
//!
//! `Maps\MapCache.ini` in the Documents data directory is rebuilt by the game, but a damaged or
//! incomplete file crashes it. A missing or malformed file is replaced by a stub; a file whose
//! map blocks lack `InitialCameraPosition` gets a default one. The original is kept once as
//! `MapCache.ini.launcher-backup`.

use crate::{fsutil, log};
use regex::{Regex, RegexBuilder};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const GAME_NAME: &str = "Zero Hour";
const DEFAULT_CAMERA_POSITION: &str = "  InitialCameraPosition = X:0.00 Y:0.00 Z:0.00";
const BLOCK_PREFIX: &str = "MapCache ";
const CAMERA_KEY: &str = "InitialCameraPosition";

static REPAIR_LOCK: Mutex<()> = Mutex::new(());

/// `MapCacheInspection`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapCacheInspection {
    pub game_name: String,
    pub path: PathBuf,
    pub exists: bool,
    pub needs_repair: bool,
    pub missing_initial_camera_positions: usize,
    pub is_malformed: bool,
    pub description: String,
}

/// `MapCacheRepairResult`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapCacheRepairResult {
    pub caches_examined: usize,
    pub caches_changed: usize,
    pub camera_positions_added: usize,
    pub caches_rebuilt: usize,
    pub errors: Vec<String>,
}

/// `<documents data>\Maps\MapCache.ini`.
pub fn cache_path(documents_data: &Path) -> PathBuf {
    documents_data.join("Maps").join("MapCache.ini")
}

fn camera_pattern() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        const NUMBER: &str = r"[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?";
        RegexBuilder::new(&format!(
            r"^\s*InitialCameraPosition\s*=\s*X:{NUMBER}\s+Y:{NUMBER}\s+Z:{NUMBER}\s*$"
        ))
        .case_insensitive(true)
        .build()
        .expect("static regex")
    })
}

fn player_start_pattern() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        RegexBuilder::new(r"^\s*Player_[1-8]_Start\s*=")
            .case_insensitive(true)
            .build()
            .expect("static regex")
    })
}

/// `char.IsWhiteSpace` in .NET also counts U+001C to U+001F.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn trim(line: &str) -> &str {
    line.trim_matches(is_space)
}

fn trim_start(line: &str) -> &str {
    line.trim_start_matches(is_space)
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// `Encoding.ASCII.GetString`: bytes above 127 become `?`.
fn decode_ascii(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| if b < 128 { char::from(b) } else { '?' })
        .collect()
}

/// `\r\n`, `\r` and `\n` all end a line; a trailing terminator yields a last empty line.
fn split_lines(content: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let bytes = content.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                lines.push(&content[start..i]);
                i += if bytes.get(i + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                start = i;
            }
            b'\n' => {
                lines.push(&content[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    lines.push(&content[start..]);
    lines
}

fn is_end(line: &str) -> bool {
    trim(line).eq_ignore_ascii_case("END")
}

/// `Analyze`: the number of map blocks without a valid camera position, and whether the
/// structure is malformed.
fn analyze(content: &str) -> (usize, bool) {
    let (mut in_block, mut has_camera, mut missing, mut malformed) = (false, false, 0, false);
    for line in split_lines(content) {
        if starts_with_ignore_case(line, BLOCK_PREFIX) {
            if in_block || trim(&line[BLOCK_PREFIX.len()..]).is_empty() {
                malformed = true;
            }
            in_block = true;
            has_camera = false;
            continue;
        }
        if is_end(line) {
            if !in_block {
                malformed = true;
                continue;
            }
            if !has_camera {
                missing += 1;
            }
            in_block = false;
            continue;
        }
        if in_block && starts_with_ignore_case(trim_start(line), CAMERA_KEY) {
            if camera_pattern().is_match(line) {
                has_camera = true;
            }
        } else if !in_block && !trim(line).is_empty() && !trim_start(line).starts_with(';') {
            malformed = true;
        }
    }
    if in_block {
        malformed = true;
    }
    (missing, malformed)
}

/// `AddMissingCameraPositions`: returns the repaired text and how many positions were added.
fn add_missing_camera_positions(content: &str) -> (String, usize) {
    let mut output: Vec<&str> = Vec::new();
    let (mut in_block, mut has_camera, mut additions) = (false, false, 0);
    for line in split_lines(content) {
        if starts_with_ignore_case(line, BLOCK_PREFIX) {
            in_block = true;
            has_camera = false;
        } else if in_block && starts_with_ignore_case(trim_start(line), CAMERA_KEY) {
            if camera_pattern().is_match(line) {
                has_camera = true;
            } else {
                output.push(DEFAULT_CAMERA_POSITION);
                has_camera = true;
                additions += 1;
                continue;
            }
        } else if in_block && !has_camera && (player_start_pattern().is_match(line) || is_end(line))
        {
            output.push(DEFAULT_CAMERA_POSITION);
            has_camera = true;
            additions += 1;
        }
        output.push(line);
        if is_end(line) {
            in_block = false;
        }
    }
    let joined = output.join("\r\n");
    (
        format!("{}\r\n", joined.trim_end_matches(['\r', '\n'])),
        additions,
    )
}

fn empty_cache() -> String {
    "; This INI file is auto-generated - do not modify\r\n\
     ; Missing map metadata will be rebuilt when the game starts\r\n"
        .to_owned()
}

/// `Inspect`.
pub fn inspect(game_name: &str, path: &Path) -> MapCacheInspection {
    let result =
        |exists, needs_repair, missing, malformed, description: String| MapCacheInspection {
            game_name: game_name.to_owned(),
            path: path.to_path_buf(),
            exists,
            needs_repair,
            missing_initial_camera_positions: missing,
            is_malformed: malformed,
            description,
        };
    if !path.is_file() {
        return result(
            false,
            true,
            0,
            false,
            format!("{game_name} MapCache.ini is missing"),
        );
    }
    match fs::read(path) {
        Ok(bytes) => {
            let invalid_bytes = bytes.iter().any(|&b| b == 0 || b > 127);
            let (missing, structure_malformed) = analyze(&decode_ascii(&bytes));
            let malformed = invalid_bytes || structure_malformed;
            let description = if malformed {
                format!("{game_name} MapCache.ini is malformed")
            } else if missing > 0 {
                format!(
                    "{game_name} MapCache.ini has {missing} incomplete map entr{}",
                    if missing == 1 { "y" } else { "ies" }
                )
            } else {
                format!("{game_name} MapCache.ini is healthy")
            };
            result(
                true,
                malformed || missing > 0,
                missing,
                malformed,
                description,
            )
        }
        Err(error) => result(
            true,
            true,
            0,
            true,
            format!("{game_name} MapCache.ini cannot be read: {error}"),
        ),
    }
}

/// `InspectZeroHourCache`.
pub fn inspect_zero_hour(documents_data: &Path) -> MapCacheInspection {
    inspect(GAME_NAME, &cache_path(documents_data))
}

/// `RepairZeroHourCache`.
pub fn repair_zero_hour(documents_data: &Path) -> MapCacheRepairResult {
    repair_cache(&inspect_zero_hour(documents_data))
}

/// `RepairCache`: needs the game data directory (the parent of `Maps`) to exist.
pub fn repair_cache(inspection: &MapCacheInspection) -> MapCacheRepairResult {
    let mut result = MapCacheRepairResult::default();
    let game_data = inspection.path.parent().and_then(Path::parent);
    if !game_data.is_some_and(Path::is_dir) {
        return result;
    }
    result.caches_examined += 1;
    if !inspection.needs_repair {
        return result;
    }
    let outcome = (|| -> io::Result<()> {
        if let Some(parent) = inspection.path.parent() {
            fs::create_dir_all(parent)?;
        }
        if !inspection.exists || inspection.is_malformed {
            write_atomically(&inspection.path, &empty_cache())?;
            result.caches_rebuilt += 1;
        } else {
            let content = decode_ascii(&fs::read(&inspection.path)?);
            let (repaired, additions) = add_missing_camera_positions(&content);
            write_atomically(&inspection.path, &repaired)?;
            result.camera_positions_added += additions;
        }
        Ok(())
    })();
    match outcome {
        Ok(()) => result.caches_changed += 1,
        Err(error) => result
            .errors
            .push(format!("{}: {error}", inspection.game_name)),
    }
    result
}

/// `WriteAtomically`: ASCII text to `<path>.<token>.new`, a one-time backup of the original,
/// then the move over the cache.
fn write_atomically(path: &Path, content: &str) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.new", fsutil::unique_token()));
    let temporary = PathBuf::from(temporary);
    let ascii: Vec<u8> = content
        .chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .collect();
    let result = (|| {
        fs::write(&temporary, ascii)?;
        if path.exists() {
            let mut backup = path.as_os_str().to_owned();
            backup.push(".launcher-backup");
            let backup = PathBuf::from(backup);
            if !backup.exists() {
                fs::copy(path, &backup)?;
            }
            let mut permissions = fs::metadata(path)?.permissions();
            if permissions.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                fs::set_permissions(path, permissions)?;
            }
        }
        fs::rename(&temporary, path)
    })();
    if temporary.exists() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// The repair under the process-wide lock, for the "Repair map cache" action.
pub fn repair_locked(documents_data: &Path) -> MapCacheRepairResult {
    let _guard = REPAIR_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    repair_zero_hour(documents_data)
}

/// `RepairAutomatically`: startup and before each launch. Skipped while the game runs, one at a
/// time, best effort: it only logs.
pub fn repair_automatically(documents_data: &Path, game_running: bool) {
    let _guard = REPAIR_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if game_running {
        log::info(
            "Map cache",
            "Automatic repair deferred while the game is running",
        );
        return;
    }
    let result = repair_zero_hour(documents_data);
    if result.errors.is_empty() {
        log::info(
            "Map cache",
            &format!(
                "Automatic check complete: {} cache repaired, {} camera positions added, {} rebuilt",
                result.caches_changed, result.camera_positions_added, result.caches_rebuilt
            ),
        );
    } else {
        log::warning("Map cache", &result.errors.join("; "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEALTHY: &str = "; header\r\n\r\nMapCache maps\\alpha\\alpha.map\r\n  fileSize = 12\r\n  InitialCameraPosition = X:10.5 Y:-2 Z:+3e2\r\n  Player_1_Start = X:1 Y:2 Z:3\r\nEND\r\n";

    fn setup(content: Option<&[u8]>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = cache_path(dir.path());
        if let Some(content) = content {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
        }
        (dir, path)
    }

    fn status(content: &str) -> MapCacheInspection {
        let (_dir, path) = setup(Some(content.as_bytes()));
        inspect("Zero Hour", &path)
    }

    #[test]
    fn healthy_files_pass_with_any_line_ending_and_case() {
        for text in [
            HEALTHY.to_owned(),
            HEALTHY.replace("\r\n", "\n"),
            HEALTHY.replace("\r\n", "\r"),
            HEALTHY
                .replace("MapCache", "mapcache")
                .replace("END", "end"),
            String::new(),
            "; only comments\n\n   \n".to_owned(),
        ] {
            let report = status(&text);
            assert!(!report.needs_repair, "{text:?}: {report:?}");
            assert_eq!(report.description, "Zero Hour MapCache.ini is healthy");
        }
    }

    #[test]
    fn missing_file_needs_repair() {
        let (_dir, path) = setup(None);
        let report = inspect("Zero Hour", &path);
        assert!(!report.exists && report.needs_repair && !report.is_malformed);
        assert_eq!(report.description, "Zero Hour MapCache.ini is missing");
    }

    #[test]
    fn structural_problems_are_malformed() {
        for (text, why) in [
            ("MapCache a\nMapCache b\nEND\n", "nested block"),
            ("MapCache \nEND\n", "empty name"),
            ("MapCache    \t\nEND\n", "blank name"),
            ("END\n", "END outside a block"),
            ("junk = 1\n", "text outside a block"),
            (
                "MapCache a\n  InitialCameraPosition = X:1 Y:2 Z:3\n",
                "unterminated",
            ),
        ] {
            let report = status(text);
            assert!(report.is_malformed && report.needs_repair, "{why}");
            assert_eq!(
                report.description, "Zero Hour MapCache.ini is malformed",
                "{why}"
            );
        }
        for bytes in [&b"; nul \x00\n"[..], &b"; caf\xc3\xa9\n"[..]] {
            let (_dir, path) = setup(Some(bytes));
            assert!(inspect("Zero Hour", &path).is_malformed);
        }
    }

    #[test]
    fn missing_camera_positions_are_counted() {
        let text = "MapCache a\n  x = 1\nEND\nMapCache b\n  InitialCameraPosition = X:1 Y:2\nEND\nMapCache c\n  InitialCameraPosition = X:1 Y:2 Z:3\nEND\n";
        let report = status(text);
        assert!(!report.is_malformed && report.needs_repair);
        assert_eq!(report.missing_initial_camera_positions, 2);
        assert_eq!(
            report.description,
            "Zero Hour MapCache.ini has 2 incomplete map entries"
        );
        let one = status("MapCache a\nEND\n");
        assert_eq!(
            one.description,
            "Zero Hour MapCache.ini has 1 incomplete map entry"
        );
    }

    #[test]
    fn camera_number_forms() {
        let ok = |value: &str| {
            camera_pattern().is_match(&format!(
                "  initialcameraposition = X:{value} Y:{value} Z:{value}  "
            ))
        };
        for value in ["1", "-1", "+1.", ".5", "-.5e3", "10.25E-2", "0.00"] {
            assert!(ok(value), "{value}");
        }
        for value in ["", "abc", "1.2.3", "e5", "--1"] {
            assert!(!ok(value), "{value}");
        }
        assert!(!camera_pattern().is_match("InitialCameraPosition = X:1 Y:2 Z:3 trailing"));
        assert!(!camera_pattern().is_match("InitialCameraPosition=X:1  Y:2"));
        assert!(camera_pattern().is_match("InitialCameraPosition=X:1\tY:2   Z:3"));
    }

    #[test]
    fn positions_are_inserted_before_player_starts_or_end() {
        let text = "MapCache a\n  fileSize = 1\n  Player_2_Start = X:1 Y:1 Z:1\n  other = 2\nEND\nMapCache b\n  numPlayers = 2\nEND\nMapCache c\n  InitialCameraPosition = bad\n  Player_1_Start = X:0 Y:0 Z:0\nEND\n";
        let (fixed, added) = add_missing_camera_positions(text);
        assert_eq!(added, 3);
        assert_eq!(
            fixed,
            "MapCache a\r\n  fileSize = 1\r\n  InitialCameraPosition = X:0.00 Y:0.00 Z:0.00\r\n  Player_2_Start = X:1 Y:1 Z:1\r\n  other = 2\r\nEND\r\nMapCache b\r\n  numPlayers = 2\r\n  InitialCameraPosition = X:0.00 Y:0.00 Z:0.00\r\nEND\r\nMapCache c\r\n  InitialCameraPosition = X:0.00 Y:0.00 Z:0.00\r\n  Player_1_Start = X:0 Y:0 Z:0\r\nEND\r\n"
        );
        // A player start after an existing position is not preceded by another one.
        let (same, none) = add_missing_camera_positions(HEALTHY);
        assert_eq!(none, 0);
        assert_eq!(same, HEALTHY);
        // Player_9 is not a start line.
        let (nine, added) = add_missing_camera_positions("MapCache a\nPlayer_9_Start = 1\nEND\n");
        assert_eq!(added, 1);
        assert_eq!(
            nine,
            "MapCache a\r\nPlayer_9_Start = 1\r\n  InitialCameraPosition = X:0.00 Y:0.00 Z:0.00\r\nEND\r\n"
        );
    }

    #[test]
    fn output_always_ends_with_one_crlf() {
        let (fixed, _) = add_missing_camera_positions("MapCache a\nEND\n\n\n");
        assert!(
            fixed.ends_with("END\r\n") && !fixed.ends_with("\r\n\r\n"),
            "{fixed:?}"
        );
        let (empty, _) = add_missing_camera_positions("");
        assert_eq!(empty, "\r\n");
    }

    #[test]
    fn repair_rebuilds_a_missing_file_without_a_backup() {
        let (dir, path) = setup(None);
        let result = repair_zero_hour(dir.path());
        assert_eq!(
            result,
            MapCacheRepairResult {
                caches_examined: 1,
                caches_changed: 1,
                camera_positions_added: 0,
                caches_rebuilt: 1,
                errors: vec![]
            }
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "; This INI file is auto-generated - do not modify\r\n; Missing map metadata will be rebuilt when the game starts\r\n"
        );
        assert!(!path.with_file_name("MapCache.ini.launcher-backup").exists());
        assert!(!inspect_zero_hour(dir.path()).needs_repair);
    }

    #[test]
    fn repair_keeps_one_backup_of_the_original() {
        let (dir, path) = setup(Some(b"garbage = 1\n"));
        let backup = path.with_file_name("MapCache.ini.launcher-backup");
        let result = repair_zero_hour(dir.path());
        assert_eq!(result.caches_rebuilt, 1);
        assert_eq!(fs::read(&backup).unwrap(), b"garbage = 1\n");
        // A later damage does not overwrite the first backup.
        fs::write(&path, "more garbage\n").unwrap();
        repair_zero_hour(dir.path());
        assert_eq!(fs::read(&backup).unwrap(), b"garbage = 1\n");
        // No temporary files remain.
        let names: Vec<String> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[test]
    fn repair_adds_positions_to_an_incomplete_cache() {
        let (dir, path) = setup(Some(
            b"MapCache a\r\n  v = 1\r\nEND\r\nMapCache b\r\nEND\r\n",
        ));
        let result = repair_zero_hour(dir.path());
        assert_eq!(result.camera_positions_added, 2);
        assert_eq!(result.caches_rebuilt, 0);
        assert!(!inspect_zero_hour(dir.path()).needs_repair);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("  InitialCameraPosition = X:0.00 Y:0.00 Z:0.00\r\nEND")
        );
        // Healthy: nothing happens.
        let again = repair_zero_hour(dir.path());
        assert_eq!(again.caches_examined, 1);
        assert_eq!(again.caches_changed, 0);
    }

    #[test]
    fn repair_clears_the_read_only_flag() {
        let (dir, path) = setup(Some(b"bad\n"));
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();
        let result = repair_zero_hour(dir.path());
        assert!(result.errors.is_empty(), "{result:?}");
        assert!(!inspect_zero_hour(dir.path()).needs_repair);
    }

    #[test]
    fn repair_needs_the_game_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("not-created");
        let result = repair_zero_hour(&missing);
        assert_eq!(result, MapCacheRepairResult::default());
        assert!(!missing.exists());
    }

    #[test]
    fn automatic_repair_waits_for_the_game_to_exit() {
        let (dir, path) = setup(Some(b"bad\n"));
        repair_automatically(dir.path(), true);
        assert_eq!(fs::read(&path).unwrap(), b"bad\n");
        repair_automatically(dir.path(), false);
        assert!(!inspect_zero_hour(dir.path()).needs_repair);
    }

    #[test]
    fn unreadable_cache_is_reported() {
        // A directory where the file should be: it is not a file, so it counts as missing.
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(cache_path(dir.path())).unwrap();
        let report = inspect_zero_hour(dir.path());
        assert!(!report.exists && report.needs_repair);
    }
}
