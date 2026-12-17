//! `state.json`: the launcher's small records in one file.
//!
//! Each record keeps the path it had as its own file, such as `live-feed.json`, and is stored in
//! `state.json` beside that path under the file name as its key. A record still in its old file
//! is read from there once, moved in and the old file removed, so call sites only swap
//! `fsutil::read_limited` and `fsutil::atomic_write` for [`read`] and [`write`]. Only records the
//! launcher process alone writes belong here: a file another process writes (the elevated
//! helper, a self-update's other copy) stays its own, because two writers of one file would lose
//! each other's changes. Within the process one lock makes every change a whole read and write.

use crate::platform::fsutil;
use serde_json::{Map, Value};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// The file name of the records file.
pub const FILE: &str = "state.json";
/// `state.json` holds a handful of small records.
const LIMIT: u64 = 4 << 20;

static LOCK: Mutex<()> = Mutex::new(());

fn locked() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `state.json` beside `record` and the record's key, its file name.
fn split(record: &Path) -> io::Result<(PathBuf, String)> {
    let key = record
        .file_name()
        .ok_or_else(|| io::Error::other(format!("{} names no record", record.display())))?
        .to_string_lossy()
        .into_owned();
    Ok((record.with_file_name(FILE), key))
}

fn load(file: &Path) -> Map<String, Value> {
    fsutil::read_limited(file, LIMIT)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(file: &Path, records: &Map<String, Value>) -> io::Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(records).map_err(io::Error::other)?;
    fsutil::atomic_write(file, &json)
}

/// A record's bytes as one JSON value: the JSON itself, else the text as a string.
fn to_value(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(bytes).into_owned()))
}

fn to_bytes(value: &Value) -> io::Result<Vec<u8>> {
    match value {
        Value::String(text) => Ok(text.clone().into_bytes()),
        other => serde_json::to_vec_pretty(other).map_err(io::Error::other),
    }
}

/// The bytes of the record `record`, as its own file held them. `NotFound` when it has none.
/// A record still in its old file is moved into `state.json` first.
pub fn read(record: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let (file, key) = split(record)?;
    let _guard = locked();
    let mut records = load(&file);
    if let Some(value) = records.get(&key) {
        return to_bytes(value);
    }
    let bytes = fsutil::read_limited(record, limit)?;
    records.insert(key, to_value(&bytes));
    // A failed move leaves the old file, read again next time.
    if save(&file, &records).is_ok() {
        let _ = std::fs::remove_file(record);
    }
    Ok(bytes)
}

/// Stores `bytes` as the record `record`, and removes its old file if it is still there.
pub fn write(record: &Path, bytes: &[u8]) -> io::Result<()> {
    let (file, key) = split(record)?;
    let _guard = locked();
    let mut records = load(&file);
    records.insert(key, to_value(bytes));
    save(&file, &records)?;
    match std::fs::remove_file(record) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Whether the record `record` exists, in `state.json` or still in its old file.
pub fn exists(record: &Path) -> bool {
    let Ok((file, key)) = split(record) else {
        return false;
    };
    let _guard = locked();
    load(&file).contains_key(&key) || record.is_file()
}

/// Removes the record `record`, from `state.json` and its old file.
pub fn remove(record: &Path) -> io::Result<()> {
    let (file, key) = split(record)?;
    let _guard = locked();
    let mut records = load(&file);
    if records.remove(&key).is_some() {
        save(&file, &records)?;
    }
    match std::fs::remove_file(record) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_kept_in_state_json_under_its_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let feed = dir.path().join("live-feed.json");
        let cleanup = dir.path().join("cleanup.json");
        assert_eq!(
            read(&feed, 4096).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(!exists(&feed));
        write(&feed, br#"["zerohour"]"#).unwrap();
        write(&cleanup, br#"{"zerohour":["settings"]}"#).unwrap();
        assert!(!feed.exists() && !cleanup.exists(), "no file of its own");
        let state: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(state["live-feed.json"], serde_json::json!(["zerohour"]));
        assert_eq!(state["cleanup.json"]["zerohour"][0], "settings");
        let back: Vec<String> = serde_json::from_slice(&read(&feed, 4096).unwrap()).unwrap();
        assert_eq!(back, ["zerohour"]);
        assert!(exists(&cleanup));
        remove(&cleanup).unwrap();
        assert!(!exists(&cleanup) && exists(&feed));
    }

    #[test]
    fn an_old_file_moves_in_on_its_first_read_or_write() {
        let dir = tempfile::tempdir().unwrap();
        let channels = dir.path().join("community-patch-channels.json");
        std::fs::write(&channels, br#"{"live":"1.0.1"}"#).unwrap();
        assert!(exists(&channels));
        let bytes = read(&channels, 4096).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["live"], "1.0.1");
        assert!(!channels.exists(), "moved into state.json");
        let again: Value = serde_json::from_slice(&read(&channels, 4096).unwrap()).unwrap();
        assert_eq!(again, value, "read back from state.json");
        // A write replaces an old file that is still there.
        let snapshot = dir.path().join("options.reconciled.json");
        std::fs::write(&snapshot, b"{}").unwrap();
        write(&snapshot, br#"{"Gamma":"50"}"#).unwrap();
        assert!(!snapshot.exists());
        let value: Value = serde_json::from_slice(&read(&snapshot, 4096).unwrap()).unwrap();
        assert_eq!(value["Gamma"], "50");
    }

    #[test]
    fn a_record_that_is_not_json_comes_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("note.txt");
        write(&text, b"D:\\Games").unwrap();
        assert_eq!(read(&text, 4096).unwrap(), b"D:\\Games");
    }
}
