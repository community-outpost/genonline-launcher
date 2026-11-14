//! Moving culprits into a backup folder and undoing it.
//!
//! The engine loads every `*.big` below the game folder recursively, so a
//! backup folder inside the game folder would still be loaded. Each moved file
//! therefore gets a `.gobak` suffix, which no `*.big` / `*.ini` mask matches. Backups the
//! standalone gen-ini-check made (`_gen-ini-check-backup`, `.gicbak`) are still put back by
//! [`undo`].

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil;

pub const BACKUP_DIR: &str = "_GeneralsOnline-INI-backup";
pub const SUFFIX: &str = ".gobak";
/// Where the standalone gen-ini-check put its backups (still read for undo).
pub const LEGACY_BACKUP_DIR: &str = "_gen-ini-check-backup";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveLog {
    pub created: String,
    pub game_dir: PathBuf,
    /// The other folders files were moved out of (Generals folder, user data); empty in logs of
    /// the standalone tool.
    #[serde(default)]
    pub extra_roots: Vec<PathBuf>,
    pub moves: Vec<Move>,
}

fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, m, d, hh, mm, ss) = crate::inicheck::paths::civil_from_secs(secs);
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}Z")
}

/// Picks the folder a file is backed up under: the game folder for its own files, otherwise
/// the extra root it lies in (Generals folder, user data). `None` for a file outside every root,
/// or one reached through a junction or symbolic link below its root (never moved).
fn backup_base(
    file: &Path,
    game_dir: &Path,
    extra_roots: &[PathBuf],
) -> Option<(PathBuf, PathBuf)> {
    for root in std::iter::once(game_dir).chain(extra_roots.iter().map(|p| p.as_path())) {
        if let Ok(rel) = file.strip_prefix(root) {
            let safe = fsutil::is_strictly_within(root, file)
                && fsutil::ensure_no_reparse_below(root, file).is_ok();
            return safe.then(|| (root.to_path_buf(), rel.to_path_buf()));
        }
    }
    None
}

/// The backup folders below `root` (Generals Online's and the standalone tool's).
fn backup_dirs(root: &Path) -> [PathBuf; 2] {
    [root.join(BACKUP_DIR), root.join(LEGACY_BACKUP_DIR)]
}

/// A log entry undo may carry out: `to` lies in a backup folder of one of `roots` and `from` in
/// that same root (not in its backup folders), with no junction or symbolic link below the root
/// on either path. `moves.json` sits in a folder other users may write to, so nothing else is
/// trusted.
fn safe_entry(entry: &Move, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| {
        let backups = backup_dirs(root);
        backups
            .iter()
            .any(|backup| fsutil::is_strictly_within(backup, &entry.to))
            && fsutil::is_strictly_within(root, &entry.from)
            && !backups
                .iter()
                .any(|backup| fsutil::is_within_or_equal(backup, &entry.from))
            && fsutil::ensure_no_reparse_below(root, &entry.from).is_ok()
            && fsutil::ensure_no_reparse_below(root, &entry.to).is_ok()
    })
}

fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(p) = to.parent() {
        std::fs::create_dir_all(p)?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(from, to)?;
            std::fs::remove_file(from)
        }
    }
}

/// Moves `files` out; returns the log (also written to `moves.json`).
pub fn move_out(
    game_dir: &Path,
    extra_roots: &[PathBuf],
    files: &[PathBuf],
) -> Result<MoveLog, String> {
    let stamp = timestamp();
    let log_dir = game_dir.join(BACKUP_DIR).join(&stamp);
    let mut log = MoveLog {
        created: stamp.clone(),
        game_dir: game_dir.to_path_buf(),
        extra_roots: extra_roots.to_vec(),
        moves: Vec::new(),
    };
    let mut errors = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for f in files {
        if !seen.insert(f.clone()) || !f.exists() {
            continue;
        }
        let Some((root, rel)) = backup_base(f, game_dir, extra_roots) else {
            errors.push(format!(
                "{}: not inside the game folders, or reached through a link; left in place",
                f.display()
            ));
            continue;
        };
        let mut to = root
            .join(BACKUP_DIR)
            .join(&stamp)
            .join(&rel)
            .into_os_string();
        to.push(SUFFIX);
        let to = PathBuf::from(to);
        if fsutil::ensure_no_reparse_below(&root, &to).is_err() {
            errors.push(format!(
                "{}: the backup folder is a link; left in place",
                f.display()
            ));
            continue;
        }
        match move_file(f, &to) {
            Ok(()) => log.moves.push(Move {
                from: f.clone(),
                to,
            }),
            Err(e) => errors.push(format!("{}: {e}", f.display())),
        }
    }
    if !log.moves.is_empty() {
        std::fs::create_dir_all(&log_dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(&log).map_err(|e| e.to_string())?;
        std::fs::write(log_dir.join("moves.json"), json).map_err(|e| e.to_string())?;
    }
    if errors.is_empty() {
        Ok(log)
    } else {
        Err(format!(
            "Moved {} file(s), but these could not be moved (close the game and any program using them):\n  {}",
            log.moves.len(),
            errors.join("\n  ")
        ))
    }
}

/// Most recent move log that still has files to restore (Generals Online's backups and the old
/// gen-ini-check ones, newest first by their time stamp).
pub fn latest_log(game_dir: &Path) -> Option<(PathBuf, MoveLog)> {
    let mut dirs: Vec<PathBuf> = [BACKUP_DIR, LEGACY_BACKUP_DIR]
        .iter()
        .filter_map(|name| std::fs::read_dir(game_dir.join(name)).ok())
        .flat_map(|entries| entries.flatten().map(|e| e.path()))
        .filter(|p| p.join("moves.json").is_file())
        .collect();
    dirs.sort_by_key(|dir| dir.file_name().map(|name| name.to_os_string()));
    for d in dirs.into_iter().rev() {
        if let Ok(t) = std::fs::read_to_string(d.join("moves.json"))
            && let Ok(log) = serde_json::from_str::<MoveLog>(&t)
            && log.moves.iter().any(|m| m.to.exists())
        {
            return Some((d, log));
        }
    }
    None
}

/// Moves the files of the latest log back. Never overwrites.
pub fn undo(game_dir: &Path) -> Result<Vec<Move>, String> {
    let Some((dir, log)) = latest_log(game_dir) else {
        return Err("Nothing to undo: no INI backup made by Generals Online was found.".into());
    };
    let mut restored = Vec::new();
    let mut errors = Vec::new();
    let roots: Vec<PathBuf> = std::iter::once(game_dir.to_path_buf())
        .chain(log.extra_roots.iter().cloned())
        .collect();
    for m in &log.moves {
        if !m.to.exists() {
            continue;
        }
        if !safe_entry(m, &roots) {
            errors.push(format!(
                "refused: {} -> {} is not a move inside the game folders",
                m.to.display(),
                m.from.display()
            ));
            continue;
        }
        if m.from.exists() {
            errors.push(format!(
                "{} already exists; left the backup at {}",
                m.from.display(),
                m.to.display()
            ));
            continue;
        }
        match move_file(&m.to, &m.from) {
            Ok(()) => restored.push(m.clone()),
            Err(e) => errors.push(format!("{}: {e}", m.from.display())),
        }
    }
    if errors.is_empty() {
        let _ = std::fs::rename(dir.join("moves.json"), dir.join("moves.undone.json"));
        Ok(restored)
    } else {
        Err(format!(
            "restored {} file(s); problems:\n  {}",
            restored.len(),
            errors.join("\n  ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_format() {
        let t = timestamp();
        assert_eq!(t.len(), 16, "{t}");
        assert!(t.ends_with('Z'));
    }

    /// L15 follow-up: backups and messages say Generals Online, and undo still puts back a
    /// backup the standalone gen-ini-check made (`_gen-ini-check-backup`, `.gicbak`).
    #[test]
    fn backups_are_generals_online_and_old_backups_still_undo() {
        assert_eq!(BACKUP_DIR, "_GeneralsOnline-INI-backup");
        assert_eq!(SUFFIX, ".gobak");
        let root = std::env::temp_dir().join(format!("gic-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("game");
        let file = game.join("990_Old.big");
        let backup = game
            .join(LEGACY_BACKUP_DIR)
            .join("20250101-000000Z")
            .join("990_Old.big.gicbak");
        std::fs::create_dir_all(backup.parent().unwrap()).unwrap();
        std::fs::write(&backup, b"old").unwrap();
        let log = MoveLog {
            created: "20250101-000000Z".into(),
            game_dir: game.clone(),
            extra_roots: Vec::new(),
            moves: vec![Move {
                from: file.clone(),
                to: backup.clone(),
            }],
        };
        std::fs::write(
            backup.parent().unwrap().join("moves.json"),
            serde_json::to_string(&log).unwrap(),
        )
        .unwrap();
        assert!(latest_log(&game).is_some());
        let restored = undo(&game).unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        assert!(!backup.exists());
        // Nothing left: the message names Generals Online, not the old tool.
        let message = undo(&game).unwrap_err();
        assert!(message.contains("Generals Online"), "{message}");
        assert!(!message.contains("gen-ini-check"), "{message}");
        // A new backup goes to the Generals Online folder.
        let log = move_out(&game, &[], std::slice::from_ref(&file)).unwrap();
        assert!(log.moves[0].to.starts_with(game.join(BACKUP_DIR)));
        assert!(log.moves[0].to.to_string_lossy().ends_with(".gobak"));
        std::fs::remove_dir_all(&root).ok();
    }

    /// A6: undo trusts nothing in `moves.json` (other users can write it): an entry that would
    /// move a backup to a folder outside the game folders, or from outside the backup folder, is
    /// refused and reported; nothing is created outside.
    #[test]
    fn undo_refuses_a_tampered_log() {
        let root = std::env::temp_dir().join(format!("gic-tamper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("game");
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let stamp = game.join(BACKUP_DIR).join("20260101-000000Z");
        std::fs::create_dir_all(&stamp).unwrap();
        let backup = stamp.join("evil.dll.gobak");
        std::fs::write(&backup, b"payload").unwrap();
        let elsewhere = outside.join("source.txt");
        std::fs::write(&elsewhere, b"not a backup").unwrap();
        let log = MoveLog {
            created: "20260101-000000Z".into(),
            game_dir: game.clone(),
            extra_roots: Vec::new(),
            moves: vec![
                // Out of the game folder.
                Move {
                    from: outside.join("evil.dll"),
                    to: backup.clone(),
                },
                // From somewhere that is not a backup folder.
                Move {
                    from: game.join("stolen.txt"),
                    to: elsewhere.clone(),
                },
            ],
        };
        std::fs::write(
            stamp.join("moves.json"),
            serde_json::to_string(&log).unwrap(),
        )
        .unwrap();
        let error = undo(&game).unwrap_err();
        assert!(error.contains("refused"), "{error}");
        assert!(!outside.join("evil.dll").exists());
        assert!(backup.exists() && elsewhere.exists());
        assert!(!game.join("stolen.txt").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    /// A5: a file outside the roots, or reached through a junction below a root, is never moved.
    #[test]
    fn move_out_refuses_files_outside_or_through_a_junction() {
        let root = std::env::temp_dir().join(format!("gic-junction-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("game");
        let outside = root.join("outside");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("Armor.ini");
        std::fs::write(&victim, b"x").unwrap();
        let link = game.join("Linked");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .is_ok_and(|o| o.status.success());
        let mut files = vec![victim.clone()];
        if made {
            files.push(link.join("Armor.ini"));
        } else {
            eprintln!("skipped the junction part: cannot create a directory junction here");
        }
        let error = move_out(&game, &[], &files).unwrap_err();
        assert!(error.contains("left in place"), "{error}");
        assert!(victim.exists());
        if made {
            std::fs::remove_dir(&link).unwrap();
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn move_and_undo_roundtrip_with_suffix() {
        let root = std::env::temp_dir().join(format!("gic-fix-{}", std::process::id()));
        let game = root.join("game");
        let other = root.join("generals");
        std::fs::create_dir_all(game.join("Data\\INI\\Object")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let a = game.join("Data\\INI\\Object\\X.ini");
        let b = game.join("990_Extra.big");
        let c = other.join("!Hotkeys.big");
        for p in [&a, &b, &c] {
            std::fs::write(p, b"x").unwrap();
        }
        let log = move_out(
            &game,
            std::slice::from_ref(&other),
            &[a.clone(), b.clone(), c.clone()],
        )
        .unwrap();
        assert_eq!(log.moves.len(), 3);
        for m in &log.moves {
            assert!(!m.from.exists() && m.to.exists());
            assert!(m.to.to_string_lossy().ends_with(SUFFIX));
            // no backup file may look like an archive or INI to the engine
            let ext =
                m.to.extension()
                    .unwrap()
                    .to_string_lossy()
                    .to_ascii_lowercase();
            assert!(ext != "big" && ext != "ini");
        }
        assert!(log.moves[0].to.starts_with(game.join(BACKUP_DIR)));
        assert!(log.moves[2].to.starts_with(other.join(BACKUP_DIR)));
        let restored = undo(&game).unwrap();
        assert_eq!(restored.len(), 3);
        for p in [&a, &b, &c] {
            assert!(p.exists());
        }
        assert!(undo(&game).is_err());
        std::fs::remove_dir_all(&root).ok();
    }
}
