//! `%LOCALAPPDATA%\genonline\settings.client.json`, the game's settings:
//! `{"schema_version": 1, "plugins": [{"name": "genonline_eos", "anticheat": true, "transport": true}]}`.
//! `plugins` is an ordered list of plugin objects: `name`, the `anticheat` and `transport` flags
//! (false when absent) and that plugin's own settings. The launcher edits only the flags of the
//! `genonline_eos` entry, and keeps every other entry, every other key and the key order as it is.

use super::json::{ANTICHEAT_BUILT_IN, ANTICHEAT_EOS, is_easy_anticheat_value, pretty};
use crate::platform::fsutil;
use serde_json::{Map, Value};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The `schema_version` the launcher writes into a new `client.json`, matching the client's `GenOnlineClientFile::SchemaVersion`.
pub const CLIENT_JSON_SCHEMA_VERSION: u64 = 1;

const PLUGINS_PATH: [&str; 1] = ["plugins"];
const ANTICHEAT: &str = "anticheat";
const TRANSPORT: &str = "transport";

/// Returns the entries of `plugins`, or `None` when the file, the key or the list is missing or unusable.
fn read_plugins(path: &Path) -> Option<Vec<Value>> {
    match read_at(path, &PLUGINS_PATH)? {
        Value::Array(list) => Some(list),
        _ => None,
    }
}

fn is_eos(entry: &Value) -> bool {
    entry
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| name.eq_ignore_ascii_case(ANTICHEAT_EOS))
}

fn flag(entry: &Value, key: &str) -> bool {
    entry.get(key) == Some(&Value::Bool(true))
}

/// The `genonline_eos` entry of `plugins` has `transport`, and a missing or unusable file counts as on because the launcher installs the plugin whenever EOS P2P is on.
pub fn read_eos_p2p(path: &Path) -> bool {
    read_plugins(path).is_none_or(|list| list.iter().any(|e| is_eos(e) && flag(e, TRANSPORT)))
}

/// The anti-cheat provider the client uses (6.8) is the name of the first `plugins` entry with `anticheat`, and `genonline_anticheat` when there is none.
pub fn read_client_anticheat(path: &Path) -> String {
    read_plugins(path)
        .and_then(|list| {
            list.iter()
                .find(|entry| flag(entry, ANTICHEAT))
                .and_then(|entry| entry.get("name")?.as_str().map(str::to_owned))
        })
        .unwrap_or_else(|| ANTICHEAT_BUILT_IN.to_owned())
}

/// Sets or clears `key` on the `genonline_eos` entry, adding the entry when it is missing and dropping it once only its name is left.
fn save_eos_flag(path: &Path, key: &str, on: bool) -> io::Result<()> {
    update_at(path, &PLUGINS_PATH, |plugins| {
        if !plugins.is_array() {
            *plugins = Value::Array(Vec::new());
        }
        let list = plugins.as_array_mut().expect("plugins was made a list");
        let found = list.iter().position(is_eos);
        let index = match (found, on) {
            (Some(index), _) => index,
            (None, true) => {
                list.push(serde_json::json!({ "name": ANTICHEAT_EOS }));
                list.len() - 1
            }
            (None, false) => return Ok(()),
        };
        let entry = list[index]
            .as_object_mut()
            .expect("is_eos matched an object");
        if on {
            entry.insert(key.to_owned(), Value::Bool(true));
        } else {
            entry.shift_remove(key);
            if entry.len() == 1 {
                list.remove(index);
            }
        }
        Ok(())
    })
}

/// Turns EOS P2P on or off through `transport` of the `genonline_eos` entry, following [`save_eos_flag`].
pub fn save_eos_p2p(path: &Path, on: bool) -> io::Result<()> {
    save_eos_flag(path, TRANSPORT, on)
}

/// Sets `anticheat` on the `genonline_eos` entry for Easy Anti-Cheat, or clears it so the built-in GenOnline Anti-Cheat runs.
pub fn save_client_anticheat(path: &Path, provider: &str) -> io::Result<()> {
    save_eos_flag(path, ANTICHEAT, is_easy_anticheat_value(provider))
}

/// Rewrites `plugins` in the list form when it is missing, in the old object form, or has stale `genonline_eos` flags, and returns whether it wrote.
pub fn sync_plugins(path: &Path, provider: &str) -> io::Result<bool> {
    let anticheat = is_easy_anticheat_value(provider);
    let transport = eos_p2p_effective(provider, read_eos_p2p(path));
    let has = |list: &[Value], key| list.iter().any(|entry| is_eos(entry) && flag(entry, key));
    let current = read_plugins(path).map(|list| (has(&list, ANTICHEAT), has(&list, TRANSPORT)));
    if current == Some((anticheat, transport)) {
        return Ok(false);
    }
    save_eos_flag(path, ANTICHEAT, anticheat)?;
    save_eos_flag(path, TRANSPORT, transport)?;
    Ok(true)
}

/// The services the game talks to (`network.environment`), written explicitly so the same bytes can be promoted from test to live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Environment {
    Live,
    Test,
}

impl Environment {
    fn name(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Test => "test",
        }
    }
}

/// Refuses a write while the game runs, because the game then owns the file and saves it itself.
fn idle(path: &Path, game_running: bool) -> io::Result<()> {
    if game_running {
        return Err(refuse(path, "the game is running"));
    }
    Ok(())
}

pub fn save_environment(
    path: &Path,
    environment: Environment,
    game_running: bool,
) -> io::Result<()> {
    idle(path, game_running)?;
    update_at(path, &["network", "environment"], |value| {
        *value = Value::from(environment.name());
        Ok(())
    })
}

/// Writes `data.include` (ordered, first listed wins) and, when given, `data.exclude`, and keys of `data` the launcher does not know stay.
pub fn save_data_lists(
    path: &Path,
    include: &[String],
    exclude: Option<&[String]>,
    game_running: bool,
) -> io::Result<()> {
    idle(path, game_running)?;
    let list = |items: &[String]| Value::Array(items.iter().cloned().map(Value::from).collect());
    update_at(path, &["data", "include"], |value| {
        *value = list(include);
        Ok(())
    })?;
    if let Some(exclude) = exclude {
        update_at(path, &["data", "exclude"], |value| {
            *value = list(exclude);
            Ok(())
        })?;
    }
    Ok(())
}

const GAME_FOLDERS_PATH: [&str; 2] = ["data", "game_folders"];
const USER_DATA_FOLDER_PATH: [&str; 2] = ["data", "user_data_folder"];

/// A retail folder in `data.game_folders`: the path ending in one separator of the system,
/// because the 2026.11 rc.4 client appends `*.big` without a separator.
fn game_folder_value(folder: &Path) -> String {
    fsutil::normalize_lexical(folder)
        .join("")
        .to_string_lossy()
        .into_owned()
}

/// The `-settings` overlay that gives the client its service folder. The folder holds
/// settings.client.json, so it cannot be written there. With `relaunch` it also tells the client
/// that the launcher starts it again when it exits with `game::launch::RELAUNCH_EXIT_CODE`.
pub fn service_folder_overlay(folder: &Path, relaunch: bool) -> String {
    let mut overlay = serde_json::json!({ "data": { "service_folder": folder.to_string_lossy() } });
    if relaunch {
        overlay["launcher"] = serde_json::json!({ "relaunch": true });
    }
    overlay.to_string()
}

/// Writes `data.user_data_folder`, the folder that holds the user data folder of each game, so
/// the client keeps its maps, replays and options where the launcher looks for them. An
/// unchanged value is not written again. Never while the game runs.
pub fn save_user_data_folder(path: &Path, folder: &Path, game_running: bool) -> io::Result<()> {
    let wanted = Value::from(folder.to_string_lossy());
    if read_at(path, &USER_DATA_FOLDER_PATH).as_ref() == Some(&wanted) {
        return Ok(());
    }
    save_value(path, &USER_DATA_FOLDER_PATH, wanted, game_running)
}

/// Writes `data.game_folders`, the retail folder per game that the client falls back to after
/// `-setCwd` and its own folder. A game without a folder has no key. Other keys stay, and an
/// unchanged value is not written again. Never while the game runs.
/// Each folder is a [`game_folder_value`], and a value an older launcher wrote without the
/// separator is rewritten.
pub fn save_game_folders(
    path: &Path,
    zero_hour: Option<&Path>,
    generals: Option<&Path>,
    game_running: bool,
) -> io::Result<()> {
    let mut wanted = read_at(path, &GAME_FOLDERS_PATH)
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Map::new()));
    let current = wanted.clone();
    let map = wanted.as_object_mut().expect("an object");
    for (key, folder) in [("zerohour", zero_hour), ("generals", generals)] {
        match folder {
            Some(folder) => {
                map.insert(key.to_owned(), Value::from(game_folder_value(folder)));
            }
            None => {
                map.remove(key);
            }
        }
    }
    if read_at(path, &GAME_FOLDERS_PATH).is_some() && wanted == current {
        return Ok(());
    }
    idle(path, game_running)?;
    update_at(path, &GAME_FOLDERS_PATH, |value| {
        if !value.is_null() && !value.is_object() {
            return Err("data.game_folders is not an object");
        }
        *value = wanted;
        Ok(())
    })
}

/// Writes any ordinary key (a path of object keys), and this is how the retail folder per game is stored.
pub fn save_value(path: &Path, keys: &[&str], value: Value, game_running: bool) -> io::Result<()> {
    idle(path, game_running)?;
    if keys.is_empty() || keys == ["schema_version"] {
        return Err(refuse(path, "that key is not an ordinary key"));
    }
    update_at(path, keys, |slot| {
        *slot = value;
        Ok(())
    })
}

/// Writes several ordinary keys in one atomic write, and nothing is written when one path is refused or a value on the way is not an object.
pub fn save_values(
    path: &Path,
    entries: &[(&[&str], Value)],
    game_running: bool,
) -> io::Result<()> {
    idle(path, game_running)?;
    let mut root = match read_for_edit(path)? {
        Existing::Editable(root) => root,
        Existing::Missing => new_root(),
        Existing::Newer => return Err(refuse(path, Unsafe::Newer.why())),
    };
    for (keys, value) in entries {
        let Some((last, parents)) = keys.split_last() else {
            return Err(refuse(path, "an empty key path"));
        };
        if *keys == ["schema_version"] {
            return Err(refuse(path, "that key is not an ordinary key"));
        }
        let mut object = root
            .as_object_mut()
            .ok_or_else(|| refuse(path, "its top level is not an object"))?;
        for key in parents {
            object = object
                .entry(*key)
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .ok_or_else(|| refuse(path, &format!("\"{key}\" is not an object")))?;
        }
        object.insert((*last).to_owned(), value.clone());
    }
    write_root(path, &root)
}

/// The entries whose value differs from the file's: a missing file, key or a value of another
/// type counts as different, and numbers compare by value (`310` is `310.0`).
pub fn changed_values<'a>(
    path: &Path,
    entries: Vec<(&'a [&'a str], Value)>,
) -> Vec<(&'a [&'a str], Value)> {
    let Some(root) = fs::read(path).ok().and_then(|bytes| parse(&bytes)) else {
        return entries;
    };
    let same = |stored: &Value, value: &Value| match (stored.as_f64(), value.as_f64()) {
        (Some(stored), Some(value)) => stored == value,
        _ => stored == value,
    };
    entries
        .into_iter()
        .filter(|(keys, value)| {
            keys.iter()
                .try_fold(&root, |node, key| node.get(*key))
                .is_none_or(|stored| !same(stored, value))
        })
        .collect()
}

/// Reads `data.include`, and `None` when the key is absent lets the game use its default list.
pub fn read_data_include(path: &Path) -> Option<Vec<String>> {
    match read_at(path, &["data", "include"])? {
        Value::Array(list) => Some(
            list.iter()
                .filter_map(|entry| entry.as_str().map(str::to_owned))
                .collect(),
        ),
        _ => None,
    }
}

/// What [`prepare_for_edit`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientJsonState {
    /// Missing or safe to edit: the saves can go ahead.
    Ready,
    /// Damaged: it was renamed to this backup, so the saves create a fresh file.
    BackedUp(PathBuf),
    /// A newer `schema_version`: left untouched, and the saves would refuse it.
    Newer,
}

/// `client.json.bak` next to `path`: where [`prepare_for_edit`] moves a damaged file.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

/// Makes `client.json` editable or says why it cannot be, moving a damaged file to [`backup_path`] and leaving a newer one untouched.
pub fn prepare_for_edit(path: &Path) -> io::Result<ClientJsonState> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ClientJsonState::Ready);
        }
        Err(error) => return Err(error),
    };
    match editable(&bytes) {
        Ok(_) => Ok(ClientJsonState::Ready),
        Err(Unsafe::Newer) => Ok(ClientJsonState::Newer),
        Err(Unsafe::Damaged(_)) => {
            let backup = backup_path(path);
            // `rename` replaces an existing file on Windows (MoveFileExW with REPLACE_EXISTING),
            // as `fsutil::atomic_write` relies on.
            fs::rename(path, &backup)?;
            Ok(ClientJsonState::BackedUp(backup))
        }
    }
}

/// EOS P2P is on whatever `client.json` says when Easy Anti-Cheat is the chosen provider.
pub fn eos_p2p_effective(anticheat: &str, stored: bool) -> bool {
    is_easy_anticheat_value(anticheat) || stored
}

/// Parses file bytes as JSON, allowing a leading UTF-8 BOM, and returns `None` when they are not valid UTF-8 (a rewrite would replace those bytes) or do not parse.
fn parse(bytes: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(bytes).ok()?;
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)).ok()
}

/// Returns the value at `keys`, or `None` when the file is missing or unparsable or the key is absent.
fn read_at(path: &Path, keys: &[&str]) -> Option<Value> {
    let root = parse(&fs::read(path).ok()?)?;
    keys.iter()
        .try_fold(&root, |value, key| value.get(*key))
        .cloned()
}

/// The value at `keys`, or `None` when the file is missing or unparsable or the key is absent.
pub fn read_value(path: &Path, keys: &[&str]) -> Option<Value> {
    read_at(path, keys)
}

fn refuse(path: &Path, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} was not changed: {why}", path.display()),
    )
}

/// Why the launcher must not edit a `client.json`.
enum Unsafe {
    /// Not the shape the launcher edits (backed up and replaced).
    Damaged(&'static str),
    /// A newer `schema_version` (left to the newer game).
    Newer,
}

impl Unsafe {
    fn why(&self) -> &'static str {
        match self {
            Self::Damaged(why) => why,
            Self::Newer => "its schema_version is newer than this launcher",
        }
    }
}

/// Returns the file as JSON when the launcher may edit it, and a newer `schema_version` is [`Unsafe::Newer`] whatever the shape.
fn editable(bytes: &[u8]) -> Result<Value, Unsafe> {
    let root = parse(bytes).ok_or(Unsafe::Damaged("it is not valid JSON"))?;
    let object = root
        .as_object()
        .ok_or(Unsafe::Damaged("its top level is not an object"))?;
    match object.get("schema_version") {
        None => {}
        // An integer or a float: `2` and `2.0` are both newer.
        Some(Value::Number(version)) => {
            if version
                .as_f64()
                .is_some_and(|version| version > CLIENT_JSON_SCHEMA_VERSION as f64)
            {
                return Err(Unsafe::Newer);
            }
        }
        Some(_) => return Err(Unsafe::Damaged("\"schema_version\" is not a number")),
    }
    if !matches!(
        object.get("plugins"),
        None | Some(Value::Null | Value::Array(_) | Value::Object(_))
    ) {
        return Err(Unsafe::Damaged("\"plugins\" is not a list"));
    }
    Ok(root)
}

/// `client.json` as the launcher found it, for an edit.
pub(super) enum Existing {
    /// No file.
    Missing,
    /// The file's JSON, as checked by [`editable`].
    Editable(Value),
    /// A newer `schema_version`: never written.
    Newer,
}

/// Reads `client.json` for an edit, and a damaged file is an `InvalidData` error that stays as it is.
pub(super) fn read_for_edit(path: &Path) -> io::Result<Existing> {
    match fs::read(path) {
        Ok(bytes) => match editable(&bytes) {
            Ok(root) => Ok(Existing::Editable(root)),
            Err(Unsafe::Newer) => Ok(Existing::Newer),
            Err(why) => Err(refuse(path, why.why())),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Existing::Missing),
        Err(error) => Err(error),
    }
}

pub(super) fn new_root() -> Value {
    serde_json::json!({ "schema_version": CLIENT_JSON_SCHEMA_VERSION })
}

/// Writes `root` atomically after checking that the launcher would still edit it, so a refused file is never written.
pub(super) fn write_root(path: &Path, root: &Value) -> io::Result<()> {
    let text = pretty(root);
    editable(text.as_bytes()).map_err(|why| refuse(path, why.why()))?;
    fsutil::atomic_write(path, text.as_bytes())
}

/// Applies `edit` to the value at `keys`, creating missing objects on the way, and writes nothing when the file is not [`editable`] or `edit` refuses the value.
fn update_at(
    path: &Path,
    keys: &[&str],
    edit: impl FnOnce(&mut Value) -> Result<(), &'static str>,
) -> io::Result<()> {
    let (last, parents) = keys
        .split_last()
        .expect("a client.json key path is not empty");
    let mut root = match read_for_edit(path)? {
        Existing::Editable(root) => root,
        Existing::Missing => new_root(),
        Existing::Newer => return Err(refuse(path, Unsafe::Newer.why())),
    };
    let Some(mut object) = root.as_object_mut() else {
        return Err(refuse(path, "its top level is not an object"));
    };
    for key in parents {
        object = object
            .entry(*key)
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| refuse(path, &format!("\"{key}\" is not an object")))?;
    }
    edit(object.entry(*last).or_insert(Value::Null)).map_err(|why| refuse(path, why))?;
    write_root(path, &root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &tempfile::TempDir, text: &str) -> std::path::PathBuf {
        let path = dir.path().join("client.json");
        fs::write(&path, text).unwrap();
        path
    }

    /// The file's JSON in compact form, with the key order kept.
    fn compact(path: &Path) -> String {
        let value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        serde_json::to_string(&value).unwrap()
    }

    #[test]
    fn read_follows_the_plugin_list() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_eos_p2p(&dir.path().join("client.json")));
        assert!(read_eos_p2p(&file(&dir, r#"{"schema_version":1}"#)));
        assert!(read_eos_p2p(&file(
            &dir,
            r#"{"plugins":[{"name":"genonline_eos","transport":true}]}"#
        )));
        assert!(read_eos_p2p(&file(
            &dir,
            r#"{"plugins":[1,{"name":"x"},{"name":"GenOnline_EOS","transport":true}]}"#
        )));
        assert!(!read_eos_p2p(&file(&dir, r#"{"plugins":[]}"#)));
        assert!(!read_eos_p2p(&file(
            &dir,
            r#"{"plugins":[{"name":"genonline_eos","transport":false}]}"#
        )));
        assert!(!read_eos_p2p(&file(
            &dir,
            r#"{"plugins":[{"name":"other","transport":true}]}"#
        )));
        // Unusable, or the old object form: on.
        assert!(read_eos_p2p(&file(&dir, "{not json")));
        assert!(read_eos_p2p(&file(&dir, r#"{"plugins":{"transport":[]}}"#)));

        assert_eq!(
            read_client_anticheat(&file(
                &dir,
                r#"{"plugins":[{"name":"a","transport":true},{"name":"genonline_eos","anticheat":true}]}"#
            )),
            "genonline_eos"
        );
        for text in [
            r#"{"plugins":[{"name":"genonline_eos","transport":true}]}"#,
            r#"{"plugins":{"anticheat":["genonline_eos"]}}"#,
            "{not json",
        ] {
            assert_eq!(
                read_client_anticheat(&file(&dir, text)),
                ANTICHEAT_BUILT_IN,
                "{text}"
            );
        }
    }

    #[test]
    fn the_launcher_writes_ordinary_keys_only_while_the_game_is_idle() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(
            &dir,
            r#"{"schema_version":1,"mine":{"keep":true},"data":{"x":1}}"#,
        );
        assert!(save_environment(&path, Environment::Test, true).is_err());
        save_environment(&path, Environment::Test, false).unwrap();
        let include = ["data/a@1.gpk".to_owned(), "data/b@2.gpk".to_owned()];
        save_data_lists(&path, &include, Some(&["*.scb".to_owned()]), false).unwrap();
        save_value(&path, &["retail", "zerohour"], Value::from("C:/ZH"), false).unwrap();
        assert!(save_value(&path, &["schema_version"], Value::from(9), false).is_err());
        assert_eq!(
            compact(&path),
            r#"{"schema_version":1,"mine":{"keep":true},"data":{"x":1,"include":["data/a@1.gpk","data/b@2.gpk"],"exclude":["*.scb"]},"network":{"environment":"test"},"retail":{"zerohour":"C:/ZH"}}"#
        );
        assert_eq!(read_data_include(&path), Some(include.to_vec()));
        assert_eq!(read_data_include(&dir.path().join("none.json")), None);
    }

    #[test]
    fn game_folders_follow_the_launcher_and_keep_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(
            &dir,
            r#"{"schema_version":1,"data":{"include":["a"],"game_folders":{"future":1}}}"#,
        );
        let zh = dir.path().join("Zero Hour");
        let generals = zh.join("ZH_Generals");
        assert!(save_game_folders(&path, Some(&zh), Some(&generals), true).is_err());
        save_game_folders(&path, Some(&zh), Some(&generals), false).unwrap();
        let both = serde_json::json!({
            "future": 1,
            "zerohour": game_folder_value(&zh),
            "generals": game_folder_value(&generals),
        });
        assert_eq!(read_at(&path, &GAME_FOLDERS_PATH), Some(both));
        // Unchanged folders are not written, so a running game does not refuse them.
        save_game_folders(&path, Some(&zh), Some(&generals), true).unwrap();
        save_game_folders(&path, Some(&zh), None, false).unwrap();
        let only_zero_hour = serde_json::json!({"future": 1, "zerohour": game_folder_value(&zh)});
        assert_eq!(read_at(&path, &GAME_FOLDERS_PATH), Some(only_zero_hour));
        assert_eq!(
            read_at(&path, &["data", "include"]),
            Some(serde_json::json!(["a"]))
        );
        let missing = dir.path().join("new.json");
        save_game_folders(&missing, None, Some(&generals), false).unwrap();
        assert_eq!(
            read_at(&missing, &GAME_FOLDERS_PATH),
            Some(serde_json::json!({"generals": game_folder_value(&generals)}))
        );
        let odd = file(&dir, r#"{"data":{"game_folders":"x"}}"#);
        assert!(save_game_folders(&odd, Some(&zh), None, false).is_err());
    }

    /// A retail folder ends in one separator of the system: one is added when missing, never
    /// doubled, and a root keeps its own.
    #[test]
    fn a_game_folder_ends_in_one_separator_of_the_system() {
        #[cfg(windows)]
        let cases = [
            (r"C:\Games\Zero Hour", r"C:\Games\Zero Hour\"),
            (r"C:\Games\Zero Hour\\", r"C:\Games\Zero Hour\"),
            (r"C:\", r"C:\"),
        ];
        #[cfg(not(windows))]
        let cases = [
            ("/Games/Zero Hour", "/Games/Zero Hour/"),
            ("/Games/Zero Hour//", "/Games/Zero Hour/"),
            ("/", "/"),
        ];
        for (folder, value) in cases {
            assert_eq!(game_folder_value(Path::new(folder)), value);
        }
    }

    /// A value an earlier launcher wrote without the separator is rewritten at the next save, and
    /// the new value is not written again.
    #[test]
    fn game_folders_rewrite_an_old_value_once() {
        let dir = tempfile::tempdir().unwrap();
        let zh = dir.path().join("Zero Hour");
        let old = serde_json::json!({
            "schema_version": 1,
            "data": {"game_folders": {"zerohour": zh.to_string_lossy()}},
        });
        let path = file(&dir, &old.to_string());
        save_game_folders(&path, Some(&zh), None, false).unwrap();
        let written = serde_json::json!({"zerohour": game_folder_value(&zh)});
        assert_eq!(read_at(&path, &GAME_FOLDERS_PATH), Some(written.clone()));
        save_game_folders(&path, Some(&zh.join("")), None, true).unwrap();
        assert_eq!(read_at(&path, &GAME_FOLDERS_PATH), Some(written));
    }

    #[test]
    fn the_user_data_folder_is_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir, r#"{"schema_version":1,"data":{"include":["a"]}}"#);
        let documents = dir.path().join("Documents");
        save_user_data_folder(&path, &documents, false).unwrap();
        assert_eq!(
            read_at(&path, &USER_DATA_FOLDER_PATH),
            Some(Value::from(documents.to_string_lossy()))
        );
        assert_eq!(
            read_at(&path, &["data", "include"]),
            Some(serde_json::json!(["a"]))
        );
        // An unchanged folder is not written, so a running game does not refuse the save.
        save_user_data_folder(&path, &documents, true).unwrap();
        assert!(save_user_data_folder(&path, &dir.path().join("Elsewhere"), true).is_err());
    }

    #[test]
    fn the_service_folder_travels_in_an_overlay() {
        let folder = Path::new("genonline");
        let overlay: Value = serde_json::from_str(&service_folder_overlay(folder, false)).unwrap();
        assert_eq!(
            overlay,
            serde_json::json!({"data": {"service_folder": "genonline"}})
        );
        let overlay: Value = serde_json::from_str(&service_folder_overlay(folder, true)).unwrap();
        assert_eq!(
            overlay,
            serde_json::json!({
                "data": {"service_folder": "genonline"},
                "launcher": {"relaunch": true}
            })
        );
    }

    #[test]
    fn the_saves_write_the_plugin_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("client.json");
        save_client_anticheat(&path, "easyanticheat").unwrap();
        save_eos_p2p(&path, true).unwrap();
        assert_eq!(
            compact(&path),
            r#"{"schema_version":1,"plugins":[{"name":"genonline_eos","anticheat":true,"transport":true}]}"#
        );
        assert_eq!(read_client_anticheat(&path), ANTICHEAT_EOS);
        assert!(read_eos_p2p(&path));
        save_client_anticheat(&path, "goanticheat").unwrap();
        assert_eq!(
            compact(&path),
            r#"{"schema_version":1,"plugins":[{"name":"genonline_eos","transport":true}]}"#
        );
        assert_eq!(read_client_anticheat(&path), ANTICHEAT_BUILT_IN);
        save_eos_p2p(&path, false).unwrap();
        assert_eq!(compact(&path), r#"{"schema_version":1,"plugins":[]}"#);
        assert!(!read_eos_p2p(&path));
        // Off on a missing file still writes the empty list.
        fs::remove_file(&path).unwrap();
        save_client_anticheat(&path, "goanticheat").unwrap();
        assert_eq!(compact(&path), r#"{"schema_version":1,"plugins":[]}"#);
    }

    #[test]
    fn the_saves_keep_other_entries_and_the_eos_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(
            &dir,
            r#"{"zz":1,"schema_version":1,"plugins":[{"name":"a","transport":true},{"name":"GenOnline_EOS","x":2},"odd"],"aa":null}"#,
        );
        save_eos_p2p(&path, true).unwrap();
        save_eos_p2p(&path, true).unwrap();
        save_client_anticheat(&path, "GenOnline_EOS").unwrap();
        assert_eq!(
            compact(&path),
            r#"{"zz":1,"schema_version":1,"plugins":[{"name":"a","transport":true},{"name":"GenOnline_EOS","x":2,"transport":true,"anticheat":true},"odd"],"aa":null}"#
        );
        // Its own settings keep the entry when both flags are off.
        save_eos_p2p(&path, false).unwrap();
        save_client_anticheat(&path, "goanticheat").unwrap();
        assert_eq!(
            compact(&path),
            r#"{"zz":1,"schema_version":1,"plugins":[{"name":"a","transport":true},{"name":"GenOnline_EOS","x":2},"odd"],"aa":null}"#
        );
        let path = file(
            &dir,
            r#"{"schema_version":1,"plugins":{"anticheat":["genonline_eos"],"transport":["genonline_eos"]},"z":2}"#,
        );
        save_client_anticheat(&path, "goanticheat").unwrap();
        assert_eq!(compact(&path), r#"{"schema_version":1,"plugins":[],"z":2}"#);
    }

    #[test]
    fn save_refuses_a_file_it_cannot_safely_edit() {
        let dir = tempfile::tempdir().unwrap();
        for text in [
            "{not json",
            "[]",
            "[1,2]",
            "null",
            r#"{"plugins":"x"}"#,
            r#"{"plugins":5}"#,
            r#"{"schema_version":2}"#,
            r#"{"schema_version":2,"plugins":[]}"#,
            r#"{"schema_version":2.0,"plugins":{}}"#,
            r#"{"schema_version":"2"}"#,
        ] {
            let path = file(&dir, text);
            assert!(save_eos_p2p(&path, false).is_err(), "{text}");
            assert!(save_eos_p2p(&path, true).is_err(), "{text}");
            assert!(
                save_client_anticheat(&path, "goanticheat").is_err(),
                "{text}"
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn easy_anticheat_forces_eos_p2p_on() {
        assert!(eos_p2p_effective("genonline_eos", false));
        assert!(eos_p2p_effective("EasyAntiCheat", false));
        assert!(!eos_p2p_effective("genonline_anticheat", false));
        assert!(!eos_p2p_effective("", false));
        assert!(eos_p2p_effective("goanticheat", true));
    }

    #[test]
    fn prepare_says_ready_for_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.json");
        assert_eq!(prepare_for_edit(&path).unwrap(), ClientJsonState::Ready);
        assert!(!path.exists());
        assert!(!backup_path(&path).exists());
    }

    #[test]
    fn prepare_leaves_a_good_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        for text in [
            r#"{"schema_version":1,"plugins":[{"name":"genonline_eos","anticheat":true}]}"#,
            r#"{"plugins":{"anticheat":["genonline_eos"]},"other":[1]}"#,
            r#"{"plugins":[1,"x"]}"#,
            "\u{feff}{}",
            r#"{"schema_version":1.0}"#,
            r#"{"schema_version":0}"#,
        ] {
            let path = file(&dir, text);
            assert_eq!(
                prepare_for_edit(&path).unwrap(),
                ClientJsonState::Ready,
                "{text}"
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            assert!(!backup_path(&path).exists(), "{text}");
        }
    }

    #[test]
    fn prepare_backs_up_each_damaged_kind() {
        for text in [
            "{not json",
            "",
            "[1,2]",
            "null",
            r#"{"plugins":"x"}"#,
            r#"{"plugins":5}"#,
            r#"{"plugins":true}"#,
            r#"{"schema_version":"9"}"#,
            r#"{"schema_version":"2","plugins":{}}"#,
            r#"{"schema_version":null}"#,
            r#"{"schema_version":[2]}"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = file(&dir, text);
            let bak = dir.path().join("client.json.bak");
            assert_eq!(backup_path(&path), bak);
            assert_eq!(
                prepare_for_edit(&path).unwrap(),
                ClientJsonState::BackedUp(bak.clone()),
                "{text}"
            );
            assert!(!path.exists(), "{text}");
            assert_eq!(fs::read_to_string(&bak).unwrap(), text);
            // The saves then create a fresh file.
            save_eos_p2p(&path, true).unwrap();
            assert_eq!(
                compact(&path),
                r#"{"schema_version":1,"plugins":[{"name":"genonline_eos","transport":true}]}"#
            );
        }
    }

    #[test]
    fn prepare_replaces_an_older_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir, "{broken");
        fs::write(backup_path(&path), "older backup").unwrap();
        assert_eq!(
            prepare_for_edit(&path).unwrap(),
            ClientJsonState::BackedUp(backup_path(&path))
        );
        assert_eq!(fs::read_to_string(backup_path(&path)).unwrap(), "{broken");
        assert!(!path.exists());
    }

    #[test]
    fn prepare_leaves_a_newer_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        // Newer wins over a shape this launcher would call damaged.
        for text in [
            r#"{"schema_version":2,"plugins":{}}"#,
            r#"{"schema_version":3,"plugins":"x"}"#,
            r#"{"schema_version":2.0}"#,
            r#"{"schema_version":1.5,"plugins":"x"}"#,
        ] {
            let path = file(&dir, text);
            assert_eq!(
                prepare_for_edit(&path).unwrap(),
                ClientJsonState::Newer,
                "{text}"
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            assert!(!backup_path(&path).exists());
        }
    }

    /// A file that is not valid UTF-8 is damaged, so it is backed up byte for byte and never rewritten with replacement characters.
    #[test]
    fn invalid_utf8_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.json");
        let bytes = b"{\"plugins\":[\"\xff\"]}";
        fs::write(&path, bytes).unwrap();
        assert!(save_eos_p2p(&path, true).is_err());
        assert!(save_client_anticheat(&path, "goanticheat").is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(
            prepare_for_edit(&path).unwrap(),
            ClientJsonState::BackedUp(backup_path(&path))
        );
        assert_eq!(fs::read(backup_path(&path)).unwrap(), bytes);

        fs::write(&path, b"\xef\xbb\xbf{\"schema_version\":1}").unwrap();
        assert_eq!(prepare_for_edit(&path).unwrap(), ClientJsonState::Ready);
        save_eos_p2p(&path, false).unwrap();
        assert_eq!(compact(&path), r#"{"schema_version":1,"plugins":[]}"#);
    }

    /// A list that already matches the choices is left byte for byte, and only a stale list is rewritten at launcher start.
    #[test]
    fn sync_rewrites_only_a_stale_plugin_list() {
        let dir = tempfile::tempdir().unwrap();
        let eac = r#"{"schema_version":1,"plugins":[{"name":"genonline_eos","anticheat":true,"transport":true}]}"#;
        let eos = r#"{"schema_version":1,"plugins":[{"name":"genonline_eos","transport":true}]}"#;
        for (before, provider, after) in [
            // The old object form, whatever it says (EOS P2P counts as on there).
            (
                r#"{"schema_version":1,"plugins":{"anticheat":["genonline_eos"],"transport":["genonline_eos"]}}"#,
                "easyanticheat",
                eac,
            ),
            (
                r#"{"schema_version":1,"plugins":{"anticheat":[],"transport":[]}}"#,
                "goanticheat",
                eos,
            ),
            (r#"{"schema_version":1}"#, "easyanticheat", eac),
            // Stale flags: Easy Anti-Cheat chosen, the list has EOS P2P only.
            (eos, "easyanticheat", eac),
            // Easy Anti-Cheat dropped: its flag goes, the transport stays.
            (eac, "goanticheat", eos),
            // Easy Anti-Cheat forces the transport on.
            (r#"{"schema_version":1,"plugins":[]}"#, "genonline_eos", eac),
        ] {
            let path = file(&dir, before);
            assert!(sync_plugins(&path, provider).unwrap(), "{before}");
            let parsed = |text: &str| serde_json::from_str::<Value>(text).unwrap();
            assert_eq!(
                parsed(&compact(&path)),
                parsed(after),
                "{before} {provider}"
            );
        }
        for (text, provider) in [
            (eac, "easyanticheat"),
            (eos, "goanticheat"),
            (r#"{"schema_version":1,"plugins":[]}"#, "goanticheat"),
        ] {
            let path = file(&dir, text);
            assert!(!sync_plugins(&path, provider).unwrap(), "{text}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        let path = dir.path().join("new").join("client.json");
        assert!(sync_plugins(&path, "easyanticheat").unwrap());
        assert_eq!(compact(&path), eac);
    }
}
