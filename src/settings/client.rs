//! `%LOCALAPPDATA%\genonline\settings.client.json`, the game's settings (CLIENT_LAYOUT):
//! `{"schema_version": 1, "plugins": [{"name": "genonline_eos", "anticheat": true, "transport": true}]}`.
//! `plugins` is an ordered list of plugin objects: `name`, the `anticheat` and `transport` flags
//! (false when absent) and that plugin's own settings. The launcher edits only the flags of the
//! `genonline_eos` entry, and keeps every other entry, every other key and the key order as it is.

use super::json::{ANTICHEAT_BUILT_IN, ANTICHEAT_EOS, is_easy_anticheat_value, pretty};
use crate::fsutil;
use serde_json::{Map, Value};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The `schema_version` the launcher writes into a new `client.json`; it matches the client's
/// `GenOnlineClientFile::SchemaVersion`. A file with a newer version is never rewritten.
pub const CLIENT_JSON_SCHEMA_VERSION: u64 = 1;

const PLUGINS_PATH: [&str; 1] = ["plugins"];
const ANTICHEAT: &str = "anticheat";
const TRANSPORT: &str = "transport";

/// The plugin entries of `plugins`; `None` when the file, the key or the list is missing or
/// unusable.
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

/// EOS P2P: the `genonline_eos` entry of `plugins` (case-insensitive) has `transport`. True when
/// the file or the list is missing or unusable (the launcher installs the plugin whenever EOS P2P
/// is on, so on is its default).
pub fn read_eos_p2p(path: &Path) -> bool {
    read_plugins(path).is_none_or(|list| list.iter().any(|e| is_eos(e) && flag(e, TRANSPORT)))
}

/// The anti-cheat provider the client uses (6.8): the name of the first `plugins` entry with
/// `anticheat`; `genonline_anticheat` when there is none or the file or the list is unusable.
pub fn read_client_anticheat(path: &Path) -> String {
    read_plugins(path)
        .and_then(|list| {
            list.iter()
                .find(|entry| flag(entry, ANTICHEAT))
                .and_then(|entry| entry.get("name")?.as_str().map(str::to_owned))
        })
        .unwrap_or_else(|| ANTICHEAT_BUILT_IN.to_owned())
}

/// Sets or clears `key` on the `genonline_eos` entry of `plugins`, adding the entry when it is
/// missing and dropping it once only its name is left. A `plugins` that is not a list (the old
/// object form) is replaced by one. Every other entry, key and the key order stay. A missing
/// file is created with `schema_version`; a file the launcher cannot safely edit is left
/// untouched.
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

/// Turns EOS P2P on or off: `transport` of the `genonline_eos` entry. Same rules as
/// [`save_eos_flag`].
pub fn save_eos_p2p(path: &Path, on: bool) -> io::Result<()> {
    save_eos_flag(path, TRANSPORT, on)
}

/// Sets the per user toggle (S12): `anticheat` on the `genonline_eos` entry for Easy Anti-Cheat,
/// cleared otherwise, so the built in GenOnline Anti-Cheat runs. Same rules as [`save_eos_flag`].
pub fn save_client_anticheat(path: &Path, provider: &str) -> io::Result<()> {
    save_eos_flag(path, ANTICHEAT, is_easy_anticheat_value(provider))
}

/// Brings `plugins` in line with the anti-cheat chosen in settings.json (`provider`) and EOS P2P
/// (on with Easy Anti-Cheat, else as stored, on when unreadable): rewrites it in the list form
/// when it is missing, the old object form, or its `genonline_eos` flags differ. Returns whether
/// it wrote. Same rules as [`save_eos_flag`].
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

/// The services the game talks to (`network.environment`, S11). The same bytes can be promoted
/// from test to live because the launcher writes this explicitly.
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

/// Refuses a write while the game runs: the game owns the file then and saves it itself (S13).
fn idle(path: &Path, game_running: bool) -> io::Result<()> {
    if game_running {
        return Err(refuse(path, "the game is running"));
    }
    Ok(())
}

/// Writes `network.environment`. Never while the game runs.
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

/// Writes `data.include` (ordered, first listed wins) and, when given, `data.exclude` (S4, S17).
/// Never while the game runs. Keys of `data` the launcher does not know stay.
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

/// Writes any ordinary key (a path of object keys) of the settings file. Never while the game
/// runs, and never `schema_version`. This is how the retail folder per game is stored.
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

/// Writes several ordinary keys (paths of object keys) in one atomic write, creating the objects
/// on the way and keeping every other key and the key order. Never while the game runs, and never
/// `schema_version`. Nothing is written when one path is refused or a value on the way is not an
/// object.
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

/// Reads `data.include`; `None` when the key is absent, so the game uses its default list.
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

/// What [`prepare_for_edit`] found (S7).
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

/// Makes `client.json` editable or says why it cannot be (S7): a damaged file is renamed to
/// [`backup_path`] (replacing an older backup); a newer one is left untouched.
/// The damaged checks are the saves' own refusal rules ([`editable`]), so a `Ready` or
/// `BackedUp` file is one the saves accept. Fails only when the file cannot be read or renamed.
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

/// EOS P2P is on whatever `client.json` says when Easy Anti-Cheat is the chosen provider (S3).
pub fn eos_p2p_effective(anticheat: &str, stored: bool) -> bool {
    is_easy_anticheat_value(anticheat) || stored
}

/// File bytes as JSON; a leading UTF-8 BOM is allowed. `None` when they are not valid UTF-8 (a
/// rewrite would replace those bytes) or do not parse.
fn parse(bytes: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(bytes).ok()?;
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)).ok()
}

/// The value at `keys`; `None` when the file is missing or unparsable, or the key is absent.
fn read_at(path: &Path, keys: &[&str]) -> Option<Value> {
    let root = parse(&fs::read(path).ok()?)?;
    keys.iter()
        .try_fold(&root, |value, key| value.get(*key))
        .cloned()
}

fn refuse(path: &Path, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} was not changed: {why}", path.display()),
    )
}

/// Why the launcher must not edit a `client.json`.
enum Unsafe {
    /// Not the shape the launcher edits (S7: backed up and replaced).
    Damaged(&'static str),
    /// A newer `schema_version` (S7: left to the newer game).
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

/// The file as JSON when the launcher may edit it: valid UTF-8 JSON, an object at the top level,
/// `schema_version` absent or a number not above [`CLIENT_JSON_SCHEMA_VERSION`], and `plugins`
/// absent, `null`, a list or an object (the old form, which the plugin saves replace). A newer
/// file is [`Unsafe::Newer`] whatever its shape.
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
    /// The file's JSON; [`editable`].
    Editable(Value),
    /// A newer `schema_version`: never written.
    Newer,
}

/// Reads `client.json` for an edit. A damaged file is an `InvalidData` error and stays as it is.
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

/// The root of a new `client.json`.
pub(super) fn new_root() -> Value {
    serde_json::json!({ "schema_version": CLIENT_JSON_SCHEMA_VERSION })
}

/// Writes `root` atomically, pretty-printed, after checking it is still a file the launcher
/// would edit; otherwise nothing is written.
pub(super) fn write_root(path: &Path, root: &Value) -> io::Result<()> {
    let text = pretty(root);
    editable(text.as_bytes()).map_err(|why| refuse(path, why.why()))?;
    fsutil::atomic_write(path, text.as_bytes())
}

/// Applies `edit` to the value at `keys` (`null` when absent), creating missing objects on the
/// way, and writes the file atomically. Nothing is written when the file is not [`editable`], a
/// value on the way is not an object, or `edit` refuses the value it finds.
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

    /// The file's JSON in compact form, key order kept.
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

    /// The three shapes the client reads: Easy Anti-Cheat, EOS P2P only, and off.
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
        // The old object form is replaced by the list.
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
            "[1,2]",
            "null",
            r#"{"plugins":"x"}"#,
            r#"{"plugins":5}"#,
            r#"{"schema_version":2,"plugins":[]}"#,
            r#"{"schema_version":2.0,"plugins":{}}"#,
            r#"{"schema_version":"2"}"#,
        ] {
            let path = file(&dir, text);
            assert!(save_eos_p2p(&path, false).is_err(), "{text}");
            assert!(save_eos_p2p(&path, true).is_err(), "{text}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn save_client_anticheat_refuses_a_file_it_cannot_safely_edit() {
        let dir = tempfile::tempdir().unwrap();
        for text in [
            "{not json",
            "[]",
            r#"{"plugins":"x"}"#,
            r#"{"schema_version":2}"#,
        ] {
            let path = file(&dir, text);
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

    /// A file that is not valid UTF-8 is damaged: never rewritten with replacement characters,
    /// backed up byte for byte instead. A leading BOM is still fine.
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

    /// Launcher start: the old object form, a missing list or stale flags are rewritten from the
    /// choices; a list that already matches is left byte for byte.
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
            // No plugins key.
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
        // A missing file is created.
        let path = dir.path().join("new").join("client.json");
        assert!(sync_plugins(&path, "easyanticheat").unwrap());
        assert_eq!(compact(&path), eac);
    }
}
