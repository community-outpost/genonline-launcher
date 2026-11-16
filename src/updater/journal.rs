//! Write-ahead rollback journal for applying an update (a deliberate deviation from spec 4.5,
//! "There is no rollback").
//!
//! Every change below the install and Documents roots is described in
//! `<install>\.generalsonline-update-journal.jsonl` and flushed to disk (`sync_data`) *before* it
//! is made. Originals are never deleted during the update: they are renamed into a per-update
//! backup folder on the same volume (`<root>\.generalsonline-rollback-<id>\<n>`), so restoring is
//! a rename back. New content is written to a temporary file next to its destination and renamed
//! into place.
//!
//! * Success: a `commit` record is flushed, then the backup folders and the journal are deleted.
//! * Failure: the records are undone in reverse order, the backup folders and the journal are
//!   deleted, and the tree is exactly as before.
//! * A killed helper leaves the journal behind. `recover` (run by the next helper, and by the
//!   launcher at start-up) undoes it the same way, or only finishes the clean-up when a `commit`
//!   record was written. Each undo step is idempotent, so a recovery that is itself interrupted
//!   can simply run again. A torn last line (a crash while appending) is ignored: its change was
//!   never started, because a record is complete on disk before its change begins.
//!
//! `UpdateLock` (`<install>\.generalsonline-update.lock`, opened without sharing) keeps the
//! launcher from recovering while a helper is still applying.

use super::UpdateError;
use crate::{fsutil, log};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

pub const JOURNAL_FILE: &str = ".generalsonline-update-journal.jsonl";
pub const LOCK_FILE: &str = ".generalsonline-update.lock";
pub const BACKUP_PREFIX: &str = ".generalsonline-rollback-";
const FORMAT: u32 = 1;
/// A journal is a few hundred KiB at most; refuse to parse anything absurd.
const MAXIMUM_JOURNAL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Record {
    Begin {
        format: u32,
        id: String,
        install: PathBuf,
        documents: PathBuf,
    },
    /// A directory about to be created (one record per missing directory, top-down).
    CreateDir {
        path: PathBuf,
    },
    /// `target` is about to receive new content through `temp`. When `backup` is set the
    /// existing file is first renamed there.
    Replace {
        target: PathBuf,
        temp: PathBuf,
        backup: Option<PathBuf>,
    },
    /// A file or directory about to be renamed into the backup folder (a delete).
    MoveAway {
        target: PathBuf,
        backup: PathBuf,
        dir: bool,
    },
    /// An empty directory about to be removed.
    RemoveDir {
        path: PathBuf,
    },
    Commit,
    /// Written during a rollback after the record at `index` was undone, so an interrupted
    /// rollback never undoes it twice (undoing a `replace` again after the `move_away` of the
    /// same path was undone would delete the restored original).
    Undone {
        index: usize,
    },
}

/// Test hook: fail or "crash" at the n-th file-system step (1-based). Steps are counted across
/// journal appends, copies, renames, creations and removals, so every point of an apply can be
/// hit.
#[derive(Debug, Default)]
pub struct FaultPlan {
    fail_at: Option<usize>,
    /// When set, the failure simulates a killed process: no rollback runs.
    crash: bool,
    steps: AtomicUsize,
    crashed: AtomicBool,
}

impl FaultPlan {
    /// Only counts steps.
    pub fn counting() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn fail_at(step: usize) -> Arc<Self> {
        Arc::new(Self {
            fail_at: Some(step),
            ..Self::default()
        })
    }

    pub fn crash_at(step: usize) -> Arc<Self> {
        Arc::new(Self {
            fail_at: Some(step),
            crash: true,
            ..Self::default()
        })
    }

    pub fn steps(&self) -> usize {
        self.steps.load(Ordering::SeqCst)
    }

    pub fn crashed(&self) -> bool {
        self.crashed.load(Ordering::SeqCst)
    }

    fn step(&self) -> io::Result<()> {
        if self.crashed() {
            return Err(io::Error::other("simulated crash"));
        }
        let step = self.steps.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_at == Some(step) {
            if self.crash {
                self.crashed.store(true, Ordering::SeqCst);
                return Err(io::Error::other("simulated crash"));
            }
            return Err(io::Error::other(format!("injected failure at step {step}")));
        }
        Ok(())
    }
}

fn step(faults: Option<&Arc<FaultPlan>>) -> io::Result<()> {
    faults.map_or(Ok(()), |f| f.step())
}

pub fn journal_path(install: &Path) -> PathBuf {
    install.join(JOURNAL_FILE)
}

pub fn journal_exists(install: &Path) -> bool {
    fs::symlink_metadata(journal_path(install)).is_ok()
}

fn backup_dirs(install: &Path, documents: &Path, id: &str) -> [PathBuf; 2] {
    let name = format!("{BACKUP_PREFIX}{id}");
    [install.join(&name), documents.join(&name)]
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Clears the read-only attribute so a file can be deleted.
fn make_writable(path: &Path) {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        let mut permissions = metadata.permissions();
        if permissions.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = fs::set_permissions(path, permissions);
        }
    }
}

fn remove_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        Ok(_) => {
            make_writable(path);
            fs::remove_file(path)
        }
    }
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// An update in progress. Dropping it without `commit` or `rollback` leaves the journal for
/// `recover` (that is what a crash looks like).
pub struct Transaction {
    file: Option<fs::File>,
    journal: PathBuf,
    id: String,
    install: PathBuf,
    documents: PathBuf,
    backups: [PathBuf; 2],
    records: Vec<Record>,
    sequence: u64,
    faults: Option<Arc<FaultPlan>>,
}

impl Transaction {
    /// Creates the journal. Fails if one already exists (recover first).
    pub fn begin(
        install: &Path,
        documents: &Path,
        faults: Option<Arc<FaultPlan>>,
    ) -> io::Result<Self> {
        let id = fsutil::unique_token();
        let journal = journal_path(install);
        step(faults.as_ref())?;
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&journal)?;
        let mut transaction = Self {
            file: Some(file),
            journal,
            backups: backup_dirs(install, documents, &id),
            install: install.to_path_buf(),
            documents: documents.to_path_buf(),
            id: id.clone(),
            records: Vec::new(),
            sequence: 0,
            faults,
        };
        let begin = Record::Begin {
            format: FORMAT,
            id,
            install: install.to_path_buf(),
            documents: documents.to_path_buf(),
        };
        if let Err(error) = transaction.append(begin) {
            // Nothing was changed yet.
            transaction.file = None;
            let _ = fs::remove_file(&transaction.journal);
            return Err(error);
        }
        Ok(transaction)
    }

    fn step(&self) -> io::Result<()> {
        step(self.faults.as_ref())
    }

    /// Write-ahead: the record is on disk before the change it describes starts.
    fn append(&mut self, record: Record) -> io::Result<()> {
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("the update journal is closed"))?;
        append_line(file, &record, self.faults.as_ref())?;
        self.records.push(record);
        Ok(())
    }

    /// The backup folder of the root `target` lives in (the Documents root wins, like
    /// `CreateEntry`, when one root contains the other).
    fn backup_dir_for(&self, target: &Path) -> io::Result<PathBuf> {
        let in_documents = fsutil::is_strictly_within(&self.documents, target);
        let in_install = fsutil::is_strictly_within(&self.install, target);
        let index = match (in_install, in_documents) {
            (_, true)
                if !in_install
                    || self.documents.components().count() >= self.install.components().count() =>
            {
                1
            }
            (true, _) => 0,
            _ => {
                return Err(io::Error::other(format!(
                    "{} is outside the update roots",
                    target.display()
                )));
            }
        };
        Ok(self.backups[index].clone())
    }

    fn next_backup(&mut self, target: &Path) -> io::Result<PathBuf> {
        let dir = self.backup_dir_for(target)?;
        self.ensure_dir(&dir)?;
        self.sequence += 1;
        Ok(dir.join(self.sequence.to_string()))
    }

    /// Creates `dir` and its missing parents, journaled: every missing directory is recorded
    /// before it is created, so a rollback removes exactly those.
    pub fn ensure_dir(&mut self, dir: &Path) -> io::Result<()> {
        let mut missing = Vec::new();
        let mut current = Some(dir);
        while let Some(path) = current {
            if exists(path) {
                break;
            }
            let inside = fsutil::is_within_or_equal(&self.install, path)
                || fsutil::is_within_or_equal(&self.documents, path);
            if !inside {
                return Err(io::Error::other(format!(
                    "{} is outside the update roots",
                    path.display()
                )));
            }
            missing.push(path.to_path_buf());
            current = path.parent();
        }
        for path in missing.into_iter().rev() {
            self.append(Record::CreateDir { path: path.clone() })?;
            self.step()?;
            if let Err(error) = fs::create_dir(&path)
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(error);
            }
        }
        Ok(())
    }

    fn temp_for(&mut self, target: &Path) -> PathBuf {
        self.sequence += 1;
        with_suffix(
            target,
            &format!(".generalsonline-{}-{}.new", self.id, self.sequence),
        )
    }

    /// `CopyFileAtomically`, journaled: the new content goes to a temporary file next to the
    /// target, the original (if any) is renamed into the backup folder, then the temporary file
    /// is renamed into place.
    pub fn place_file(&mut self, source: &Path, target: &Path) -> io::Result<()> {
        self.place(target, |temp| {
            fs::copy(source, temp)?;
            fs::OpenOptions::new().write(true).open(temp)?.sync_all()
        })
    }

    /// Like `place_file` for generated content (settings, inventory, marker).
    pub fn place_bytes(&mut self, bytes: &[u8], target: &Path) -> io::Result<()> {
        self.place(target, |temp| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(temp)?;
            file.write_all(bytes)?;
            file.sync_all()
        })
    }

    fn place(
        &mut self,
        target: &Path,
        write: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        if fs::symlink_metadata(target).is_ok_and(|m| m.is_dir()) {
            return Err(io::Error::other(format!(
                "{} is a directory, not a file",
                target.display()
            )));
        }
        if let Some(parent) = target.parent() {
            self.ensure_dir(parent)?;
        }
        let backup = if exists(target) {
            Some(self.next_backup(target)?)
        } else {
            None
        };
        let temp = self.temp_for(target);
        self.append(Record::Replace {
            target: target.to_path_buf(),
            temp: temp.clone(),
            backup: backup.clone(),
        })?;
        self.step()?;
        write(&temp)?;
        if let Some(backup) = &backup {
            self.step()?;
            fs::rename(target, backup)?;
        }
        self.step()?;
        fs::rename(&temp, target)
    }

    /// A delete, journaled: the file or directory is renamed into the backup folder. Returns
    /// false when nothing exists at `target`.
    pub fn move_away(&mut self, target: &Path) -> io::Result<bool> {
        let Ok(metadata) = fs::symlink_metadata(target) else {
            return Ok(false);
        };
        let backup = self.next_backup(target)?;
        self.append(Record::MoveAway {
            target: target.to_path_buf(),
            backup: backup.clone(),
            dir: metadata.is_dir(),
        })?;
        self.step()?;
        fs::rename(target, &backup)?;
        Ok(true)
    }

    /// Removes `path` if it is an empty directory. Returns whether it did.
    pub fn remove_empty_dir(&mut self, path: &Path) -> io::Result<bool> {
        let empty = fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none());
        if !empty {
            return Ok(false);
        }
        self.append(Record::RemoveDir {
            path: path.to_path_buf(),
        })?;
        self.step()?;
        fs::remove_dir(path)?;
        Ok(true)
    }

    /// Writes the commit record: from here on the update stands, even after a crash.
    pub fn mark_committed(&mut self) -> io::Result<()> {
        self.append(Record::Commit)
    }

    /// After `mark_committed`: deletes the backups and the journal. An error leaves them for
    /// `recover` to delete; it does not undo the update.
    pub fn finish(mut self) -> io::Result<()> {
        if self.records.last() != Some(&Record::Commit) {
            return Err(io::Error::other("the update was not committed"));
        }
        self.file = None;
        cleanup(&self.journal, &self.backups, self.faults.as_ref())
    }

    /// `mark_committed` then `finish`.
    pub fn commit(mut self) -> io::Result<()> {
        self.mark_committed()?;
        self.finish()
    }

    /// Undoes everything in reverse order and removes the journal. On error the journal stays
    /// for a later `recover`.
    pub fn rollback(mut self) -> io::Result<()> {
        let mut file = self
            .file
            .take()
            .ok_or_else(|| io::Error::other("the update journal is closed"))?;
        let faults = self.faults.clone();
        undo_all(
            &self.records,
            &HashSet::new(),
            faults.as_ref(),
            &mut |index| append_line(&mut file, &Record::Undone { index }, faults.as_ref()),
        )?;
        drop(file);
        cleanup(&self.journal, &self.backups, self.faults.as_ref())
    }

    pub fn faults(&self) -> Option<&Arc<FaultPlan>> {
        self.faults.as_ref()
    }
}

/// Deletes the backup folders, then the journal (in that order, so an interrupted clean-up is
/// redone by `recover`).
fn cleanup(journal: &Path, backups: &[PathBuf], faults: Option<&Arc<FaultPlan>>) -> io::Result<()> {
    for backup in backups {
        if exists(backup) {
            step(faults)?;
            fs::remove_dir_all(backup)?;
        }
    }
    step(faults)?;
    match fs::remove_file(journal) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn ensure_parent(path: &Path) -> io::Result<()> {
    match path.parent() {
        Some(parent) if !exists(parent) => fs::create_dir_all(parent),
        _ => Ok(()),
    }
}

fn append_line(
    file: &mut fs::File,
    record: &Record,
    faults: Option<&Arc<FaultPlan>>,
) -> io::Result<()> {
    step(faults)?;
    let mut line = serde_json::to_string(record).map_err(io::Error::other)?;
    line.push('\n');
    file.write_all(line.as_bytes())?;
    file.sync_data()
}

/// Undoes one record. Safe to repeat on its own and safe when the change never happened.
fn undo(record: &Record, faults: Option<&Arc<FaultPlan>>) -> io::Result<()> {
    match record {
        Record::Begin { .. } | Record::Commit | Record::Undone { .. } => Ok(()),
        Record::CreateDir { path } => {
            if !exists(path) {
                return Ok(());
            }
            step(faults)?;
            match fs::remove_dir(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => {
                    // Not empty: something we did not create is inside. Keep it.
                    log::warning(
                        super::AREA,
                        &format!("Kept directory {} during rollback: {error}", path.display()),
                    );
                    Ok(())
                }
            }
        }
        Record::Replace {
            target,
            temp,
            backup,
        } => {
            if exists(temp) {
                step(faults)?;
                remove_any(temp)?;
            }
            match backup {
                Some(backup) if exists(backup) => {
                    if exists(target) {
                        step(faults)?;
                        remove_any(target)?;
                    }
                    ensure_parent(target)?;
                    step(faults)?;
                    fs::rename(backup, target)
                }
                // The original was never moved, or is already back.
                Some(_) => Ok(()),
                None => {
                    if exists(target) {
                        step(faults)?;
                        remove_any(target)?;
                    }
                    Ok(())
                }
            }
        }
        Record::MoveAway { target, backup, .. } => {
            if !exists(backup) {
                return Ok(());
            }
            if exists(target) {
                // Everything at `target` appeared after the original was moved away.
                step(faults)?;
                remove_any(target)?;
            }
            ensure_parent(target)?;
            step(faults)?;
            fs::rename(backup, target)
        }
        Record::RemoveDir { path } => {
            if exists(path) {
                return Ok(());
            }
            step(faults)?;
            fs::create_dir_all(path)
        }
    }
}

/// Undoes the records in reverse order, skipping those already undone, and reports each one
/// through `mark` right after it is undone.
fn undo_all(
    records: &[Record],
    done: &HashSet<usize>,
    faults: Option<&Arc<FaultPlan>>,
    mark: &mut dyn FnMut(usize) -> io::Result<()>,
) -> io::Result<()> {
    for (index, record) in records.iter().enumerate().rev() {
        let changes = !matches!(
            record,
            Record::Begin { .. } | Record::Commit | Record::Undone { .. }
        );
        if !changes || done.contains(&index) {
            continue;
        }
        undo(record, faults)?;
        mark(index)?;
    }
    Ok(())
}

/// What `recover` found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// No journal.
    Nothing,
    /// An unfinished update was undone.
    RolledBack,
    /// The update had committed; only the clean-up was finished.
    Completed,
}

fn corrupt(detail: impl std::fmt::Display) -> UpdateError {
    UpdateError::JournalUnusable(detail.to_string())
}

/// Reads and checks the journal without changing anything: `Err(UpdateError::JournalUnusable)`
/// when it is corrupt, written for other folders or refused, which no recovery (elevated or not)
/// can change. Used where the update lock cannot be taken (a folder this account cannot write).
pub fn check(install: &Path, documents: &Path) -> Result<(), UpdateError> {
    if !journal_exists(install) {
        return Ok(());
    }
    read_journal(install, documents).map(drop)
}

/// Moves an unusable journal out of the way (`<journal>.unusable-<token>` next to it; never
/// deleted, so it can still be looked at) so a repair can start a new one. Run it while holding
/// the `UpdateLock`. The backup folders it names are left as they are.
pub fn set_aside(install: &Path) -> io::Result<PathBuf> {
    let journal = journal_path(install);
    if !journal_exists(install) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "there is no update journal",
        ));
    }
    let kept = with_suffix(&journal, &format!(".unusable-{}", fsutil::unique_token()));
    fs::rename(&journal, &kept)?;
    log::warning(
        super::AREA,
        &format!(
            "Set the unusable update journal aside as {}",
            kept.display()
        ),
    );
    Ok(kept)
}

fn same_path(a: &Path, b: &Path) -> bool {
    fsutil::is_within_or_equal(a, b) && fsutil::is_within_or_equal(b, a)
}

/// The records, the two backup folders and the length of the complete part of the file.
type JournalContents = (Vec<Record>, [PathBuf; 2], u64);

/// Reads and checks a journal: the first record is `begin` for these roots, every path stays
/// inside them (backups inside the backup folders, created directories may be a root itself)
/// and only the last line may be torn. `Ok(None)` when the journal holds no complete record (the
/// helper died before its first change).
fn read_journal(install: &Path, documents: &Path) -> Result<Option<JournalContents>, UpdateError> {
    let path = journal_path(install);
    let bytes = fsutil::read_limited(&path, MAXIMUM_JOURNAL_BYTES).map_err(|error| {
        // Too large to be one of ours.
        if error.kind() == io::ErrorKind::InvalidData {
            corrupt(error)
        } else {
            UpdateError::Io(error)
        }
    })?;
    let mut records = Vec::new();
    // Bytes up to the end of the last complete record.
    let mut valid_len = 0usize;
    let mut offset = 0usize;
    let pieces: Vec<&[u8]> = bytes.split_inclusive(|b| *b == b'\n').collect();
    for (index, piece) in pieces.iter().enumerate() {
        offset += piece.len();
        let line = String::from_utf8_lossy(piece);
        if line.trim().is_empty() {
            continue;
        }
        let parsed = serde_json::from_str::<Record>(line.trim());
        // A record counts once its line break is on disk. A torn last line is a crash while
        // appending: that change never started.
        if index + 1 == pieces.len() && (!piece.ends_with(b"\n") || parsed.is_err()) {
            continue;
        }
        records.push(parsed.map_err(corrupt)?);
        valid_len = offset;
    }
    if records.is_empty() {
        return Ok(None);
    }
    let valid_len = valid_len as u64;
    let Some(Record::Begin {
        format,
        id,
        install: journal_install,
        documents: journal_documents,
    }) = records.first().cloned()
    else {
        return Err(corrupt("it does not start with a begin record"));
    };
    if format != FORMAT {
        return Err(corrupt(format!("unknown format {format}")));
    }
    if !same_path(&journal_install, install) || !same_path(&journal_documents, documents) {
        return Err(corrupt(format!(
            "it belongs to {} and {}",
            journal_install.display(),
            journal_documents.display()
        )));
    }
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(corrupt("invalid id"));
    }
    let backups = backup_dirs(install, documents, &id);
    let in_roots = |p: &Path| {
        fsutil::is_strictly_within(install, p) || fsutil::is_strictly_within(documents, p)
    };
    let in_backups = |p: &Path| backups.iter().any(|b| fsutil::is_strictly_within(b, p));
    let count = records.len();
    for record in &records[1..] {
        let valid = match record {
            Record::Begin { .. } => false,
            Record::Commit => true,
            Record::Undone { index } => *index > 0 && *index < count,
            Record::CreateDir { path } => {
                in_roots(path) || same_path(path, documents) || same_path(path, install)
            }
            Record::Replace {
                target,
                temp,
                backup,
            } => in_roots(target) && in_roots(temp) && backup.as_deref().is_none_or(in_backups),
            Record::MoveAway { target, backup, .. } => in_roots(target) && in_backups(backup),
            Record::RemoveDir { path } => in_roots(path),
        };
        if !valid {
            return Err(corrupt(format!("unexpected record {record:?}")));
        }
        // Nothing below a root may pass through a link.
        let paths: Vec<&Path> = match record {
            Record::CreateDir { path } | Record::RemoveDir { path } => vec![path],
            Record::Replace {
                target,
                temp,
                backup,
            } => {
                let mut v = vec![target.as_path(), temp.as_path()];
                v.extend(backup.as_deref());
                v
            }
            Record::MoveAway { target, backup, .. } => vec![target, backup],
            _ => Vec::new(),
        };
        for path in paths {
            let root = if fsutil::is_within_or_equal(documents, path)
                && (!fsutil::is_within_or_equal(install, path)
                    || documents.components().count() >= install.components().count())
            {
                documents
            } else {
                install
            };
            fsutil::ensure_no_reparse_below(root, path)
                .map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
        }
    }
    Ok(Some((records, backups, valid_len)))
}

/// Finishes or undoes an update a killed helper left behind. Run it while holding the
/// `UpdateLock`.
pub fn recover(
    install: &Path,
    documents: &Path,
    faults: Option<Arc<FaultPlan>>,
) -> Result<Recovery, UpdateError> {
    if !journal_exists(install) {
        return Ok(Recovery::Nothing);
    }
    let journal = journal_path(install);
    let Some((records, backups, valid_len)) = read_journal(install, documents)? else {
        step(faults.as_ref())?;
        fs::remove_file(&journal)?;
        return Ok(Recovery::Nothing);
    };
    if records.contains(&Record::Commit) {
        cleanup(&journal, &backups, faults.as_ref())?;
        log::info(super::AREA, "Finished the clean-up of a completed update");
        return Ok(Recovery::Completed);
    }
    let done: HashSet<usize> = records
        .iter()
        .filter_map(|r| match r {
            Record::Undone { index } => Some(*index),
            _ => None,
        })
        .collect();
    let mut file = fs::OpenOptions::new().write(true).open(&journal)?;
    // Drop a torn last line so the markers start on their own line.
    file.set_len(valid_len)?;
    file.seek(io::SeekFrom::End(0))?;
    let marker_faults = faults.clone();
    undo_all(&records, &done, faults.as_ref(), &mut |index| {
        append_line(&mut file, &Record::Undone { index }, marker_faults.as_ref())
    })?;
    drop(file);
    cleanup(&journal, &backups, faults.as_ref())?;
    log::warning(
        super::AREA,
        "An interrupted update was rolled back; the previous installation is restored",
    );
    Ok(Recovery::RolledBack)
}

/// Held while an update is applied or recovered. Another holder gets `UpdateError::Busy`.
pub struct UpdateLock {
    file: Option<fs::File>,
    path: PathBuf,
}

impl UpdateLock {
    pub fn acquire(install: &Path) -> Result<Self, UpdateError> {
        let path = install.join(LOCK_FILE);
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // No sharing: a second open fails with ERROR_SHARING_VIOLATION (32).
            options.share_mode(0);
        }
        match options.open(&path) {
            Ok(file) => Ok(Self {
                file: Some(file),
                path,
            }),
            Err(error) if error.raw_os_error() == Some(32) => Err(UpdateError::Busy),
            // A folder this account cannot write to (Program Files without elevation): a
            // read-only probe still tells whether a helper holds the lock.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                let mut probe = fs::OpenOptions::new();
                probe.read(true);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    probe.share_mode(0);
                }
                match probe.open(&path) {
                    Err(probe_error) if probe_error.raw_os_error() == Some(32) => {
                        Err(UpdateError::Busy)
                    }
                    _ => Err(UpdateError::Io(error)),
                }
            }
            Err(error) => Err(UpdateError::Io(error)),
        }
    }

    /// True when a helper holds the lock right now.
    pub fn is_held(install: &Path) -> bool {
        matches!(Self::acquire(install), Err(UpdateError::Busy))
    }
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        self.file = None;
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::testkit::snapshot;

    /// The initial tree (the Documents root does not exist yet).
    fn reset(install: &Path, documents: &Path) {
        for root in [install, documents] {
            if root.exists() {
                fs::remove_dir_all(root).unwrap();
            }
        }
        fs::create_dir_all(install.join("sub")).unwrap();
        fs::write(install.join("a.txt"), "old a").unwrap();
        fs::write(install.join("sub/b.txt"), "old b").unwrap();
        fs::create_dir_all(install.join("deleteme/inner")).unwrap();
        fs::write(install.join("deleteme/inner/c.txt"), "c").unwrap();
    }

    fn roots() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let install = dir.path().join("game");
        let documents = dir.path().join("docs");
        reset(&install, &documents);
        (dir, install, documents)
    }

    /// A small update touching every record kind.
    fn script(
        tx: &mut Transaction,
        install: &Path,
        documents: &Path,
        source: &Path,
    ) -> io::Result<()> {
        tx.move_away(&install.join("deleteme"))?;
        tx.move_away(&install.join("sub/b.txt"))?;
        tx.remove_empty_dir(&install.join("sub"))?;
        tx.place_file(source, &install.join("a.txt"))?;
        tx.place_file(source, &install.join("new/deep/n.txt"))?;
        tx.place_bytes(b"generated", &documents.join("Maps/x.map"))?;
        tx.place_bytes(b"again", &install.join("new/deep/n.txt"))?;
        Ok(())
    }

    fn source(dir: &Path) -> PathBuf {
        let path = dir.join("source.bin");
        fs::write(&path, "new content").unwrap();
        path
    }

    #[test]
    fn commit_applies_and_cleans_up() {
        let (dir, install, documents) = roots();
        let src = source(dir.path());
        let mut tx = Transaction::begin(&install, &documents, None).unwrap();
        script(&mut tx, &install, &documents, &src).unwrap();
        tx.commit().unwrap();
        assert_eq!(
            fs::read_to_string(install.join("a.txt")).unwrap(),
            "new content"
        );
        assert_eq!(
            fs::read_to_string(install.join("new/deep/n.txt")).unwrap(),
            "again"
        );
        assert!(!install.join("deleteme").exists() && !install.join("sub").exists());
        assert!(!journal_exists(&install));
        let leftovers: Vec<_> = fs::read_dir(&install)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".generalsonline"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert!(fs::read_dir(&documents).unwrap().all(|e| {
            !e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(BACKUP_PREFIX)
        }));
    }

    #[test]
    fn a_failure_at_every_step_rolls_back_exactly() {
        let (dir, install, documents) = roots();
        let src = source(dir.path());
        let before = snapshot(dir.path());
        let counting = FaultPlan::counting();
        {
            // Dry run in a copy to count the steps.
            let (copy_dir, copy_install, copy_docs) = roots();
            let copy_src = source(copy_dir.path());
            let mut tx =
                Transaction::begin(&copy_install, &copy_docs, Some(counting.clone())).unwrap();
            script(&mut tx, &copy_install, &copy_docs, &copy_src).unwrap();
        }
        let total = counting.steps();
        assert!(total > 20, "{total}");
        for fail_at in 1..=total {
            let faults = FaultPlan::fail_at(fail_at);
            let result = Transaction::begin(&install, &documents, Some(faults.clone())).and_then(
                |mut tx| match script(&mut tx, &install, &documents, &src) {
                    Ok(()) => Ok(Some(tx)),
                    Err(error) => {
                        tx.rollback().unwrap();
                        Err(error)
                    }
                },
            );
            assert!(result.is_err(), "step {fail_at} did not fail");
            assert_eq!(
                snapshot(dir.path()),
                before,
                "tree differs after failing at step {fail_at}"
            );
        }
    }

    #[test]
    fn a_crash_at_every_step_is_recovered_exactly() {
        let (dir, install, documents) = roots();
        let src = source(dir.path());
        let before = snapshot(dir.path());
        let counting = FaultPlan::counting();
        {
            let (copy_dir, copy_install, copy_docs) = roots();
            let copy_src = source(copy_dir.path());
            let mut tx =
                Transaction::begin(&copy_install, &copy_docs, Some(counting.clone())).unwrap();
            script(&mut tx, &copy_install, &copy_docs, &copy_src).unwrap();
            tx.commit().unwrap();
        }
        let total = counting.steps();
        for crash_at in 1..=total {
            let faults = FaultPlan::crash_at(crash_at);
            if let Ok(mut tx) = Transaction::begin(&install, &documents, Some(faults.clone())) {
                let outcome = script(&mut tx, &install, &documents, &src);
                if outcome.is_ok() {
                    // The crash hits the commit or its clean-up instead.
                    let _ = tx.commit();
                }
                // Dropped without rollback: the process "died".
            }
            assert!(faults.crashed(), "step {crash_at} did not crash");
            let recovery = recover(&install, &documents, None).unwrap();
            if recovery == Recovery::Completed {
                // Crashed after the commit record: the update stands; reset for the next round.
                assert_eq!(
                    fs::read_to_string(install.join("a.txt")).unwrap(),
                    "new content"
                );
                assert_eq!(
                    fs::read_to_string(documents.join("Maps/x.map")).unwrap(),
                    "generated"
                );
                reset(&install, &documents);
            }
            assert_eq!(
                snapshot(dir.path()),
                before,
                "tree differs after crashing at step {crash_at}"
            );
            assert!(!journal_exists(&install));
        }
    }

    #[test]
    fn an_interrupted_recovery_can_run_again() {
        let (dir, install, documents) = roots();
        let src = source(dir.path());
        let before = snapshot(dir.path());
        let mut tx = Transaction::begin(&install, &documents, None).unwrap();
        script(&mut tx, &install, &documents, &src).unwrap();
        drop(tx);
        // Recovery itself crashes at each of its steps, then a clean recovery finishes.
        let mut crash_at = 1;
        loop {
            let faults = FaultPlan::crash_at(crash_at);
            let result = recover(&install, &documents, Some(faults.clone()));
            if !faults.crashed() {
                assert_eq!(result.unwrap(), Recovery::RolledBack);
                break;
            }
            assert!(journal_exists(&install) || snapshot(dir.path()) == before);
            crash_at += 1;
        }
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn a_torn_last_line_is_ignored_but_a_corrupt_middle_is_refused() {
        let (dir, install, documents) = roots();
        let src = source(dir.path());
        let before = snapshot(dir.path());
        let mut tx = Transaction::begin(&install, &documents, None).unwrap();
        script(&mut tx, &install, &documents, &src).unwrap();
        drop(tx);
        let path = journal_path(&install);
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("{\"op\":\"repl");
        fs::write(&path, &text).unwrap();
        assert_eq!(
            recover(&install, &documents, None).unwrap(),
            Recovery::RolledBack
        );
        assert_eq!(snapshot(dir.path()), before);

        let mut tx = Transaction::begin(&install, &documents, None).unwrap();
        script(&mut tx, &install, &documents, &src).unwrap();
        drop(tx);
        let text = fs::read_to_string(&path).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        lines.insert(2, "garbage");
        fs::write(&path, lines.join("\n")).unwrap();
        assert!(recover(&install, &documents, None).is_err());
        assert!(journal_exists(&install));
    }

    #[test]
    fn journals_pointing_outside_the_roots_are_refused() {
        let (dir, install, documents) = roots();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, "keep").unwrap();
        let begin = serde_json::to_string(&Record::Begin {
            format: FORMAT,
            id: "abc".into(),
            install: install.clone(),
            documents: documents.clone(),
        })
        .unwrap();
        let evil = serde_json::to_string(&Record::Replace {
            target: outside.clone(),
            temp: install.join("t.new"),
            backup: None,
        })
        .unwrap();
        fs::write(journal_path(&install), format!("{begin}\n{evil}\n")).unwrap();
        assert!(recover(&install, &documents, None).is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");
        // Wrong roots are refused too.
        fs::write(journal_path(&install), format!("{begin}\n")).unwrap();
        assert!(recover(&install, &dir.path().join("other"), None).is_err());
    }

    #[test]
    fn an_unusable_journal_is_told_apart_and_set_aside_never_deleted() {
        let (dir, install, documents) = roots();
        // Corrupt.
        fs::write(journal_path(&install), "{not json}\n{\"also\":1}\n").unwrap();
        assert!(matches!(
            recover(&install, &documents, None),
            Err(UpdateError::JournalUnusable(_))
        ));
        assert!(matches!(
            check(&install, &documents),
            Err(UpdateError::JournalUnusable(_))
        ));
        // Written for other folders (the roots changed).
        let begin = serde_json::to_string(&Record::Begin {
            format: FORMAT,
            id: "abc".into(),
            install: install.clone(),
            documents: documents.clone(),
        })
        .unwrap();
        fs::write(journal_path(&install), format!("{begin}\n")).unwrap();
        assert!(matches!(
            recover(&install, &dir.path().join("other"), None),
            Err(UpdateError::JournalUnusable(_))
        ));
        // A usable journal passes the read-only check and changes nothing.
        assert!(check(&install, &documents).is_ok());
        assert!(journal_exists(&install));
        // Set aside: renamed next to the game, the bytes kept.
        fs::write(journal_path(&install), "garbage\n{}\n").unwrap();
        let kept = set_aside(&install).unwrap();
        assert!(!journal_exists(&install));
        assert_eq!(kept.parent(), Some(install.as_path()));
        assert_eq!(fs::read_to_string(&kept).unwrap(), "garbage\n{}\n");
        assert_eq!(
            recover(&install, &documents, None).unwrap(),
            Recovery::Nothing
        );
        // Without a journal there is nothing to set aside.
        assert!(set_aside(&install).is_err());
    }

    #[test]
    fn the_lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let lock = UpdateLock::acquire(dir.path()).unwrap();
        assert!(matches!(
            UpdateLock::acquire(dir.path()),
            Err(UpdateError::Busy)
        ));
        assert!(UpdateLock::is_held(dir.path()));
        drop(lock);
        assert!(!UpdateLock::is_held(dir.path()));
        assert!(!dir.path().join(LOCK_FILE).exists());
    }

    #[test]
    fn read_only_originals_are_restored() {
        let (dir, install, documents) = roots();
        let mut permissions = fs::metadata(install.join("a.txt")).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(install.join("a.txt"), permissions).unwrap();
        let src = source(dir.path());
        let before = snapshot(dir.path());
        let mut tx = Transaction::begin(&install, &documents, None).unwrap();
        tx.place_file(&src, &install.join("a.txt")).unwrap();
        tx.rollback().unwrap();
        assert_eq!(snapshot(dir.path()), before);
        assert!(
            fs::metadata(install.join("a.txt"))
                .unwrap()
                .permissions()
                .readonly()
        );
        // And replacing it works.
        let mut tx = Transaction::begin(&install, &documents, None).unwrap();
        tx.place_file(&src, &install.join("a.txt")).unwrap();
        tx.commit().unwrap();
        assert_eq!(
            fs::read_to_string(install.join("a.txt")).unwrap(),
            "new content"
        );
    }
}
