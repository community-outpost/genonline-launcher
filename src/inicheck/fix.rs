//! Moving culprits into a backup folder and undoing it.
//!
//! The engine loads every `*.big` below the game folder recursively, so a
//! backup folder inside the game folder would still be loaded. Each moved file
//! therefore gets a `.gicbak` suffix, which no `*.big` / `*.ini` mask matches.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const BACKUP_DIR: &str = "_gen-ini-check-backup";
pub const SUFFIX: &str = ".gicbak";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveLog {
    pub created: String,
    pub game_dir: PathBuf,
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

/// Picks the folder a file is backed up under: the game folder for its own
/// files, otherwise the file's parent folder (e.g. Generals folder, user data).
fn backup_base<'a>(
    file: &Path,
    game_dir: &'a Path,
    extra_roots: &'a [PathBuf],
) -> (PathBuf, PathBuf) {
    for root in std::iter::once(game_dir).chain(extra_roots.iter().map(|p| p.as_path())) {
        if let Ok(rel) = file.strip_prefix(root) {
            return (root.to_path_buf(), rel.to_path_buf());
        }
    }
    let parent = file.parent().unwrap_or(Path::new(".")).to_path_buf();
    let name = PathBuf::from(file.file_name().unwrap_or_default());
    (parent, name)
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
        moves: Vec::new(),
    };
    let mut errors = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for f in files {
        if !seen.insert(f.clone()) || !f.exists() {
            continue;
        }
        let (root, rel) = backup_base(f, game_dir, extra_roots);
        let mut to = root
            .join(BACKUP_DIR)
            .join(&stamp)
            .join(&rel)
            .into_os_string();
        to.push(SUFFIX);
        let to = PathBuf::from(to);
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
            "moved {} file(s), but these failed (try running as administrator, or close programs using them):\n  {}",
            log.moves.len(),
            errors.join("\n  ")
        ))
    }
}

/// Most recent move log that still has files to restore.
pub fn latest_log(game_dir: &Path) -> Option<(PathBuf, MoveLog)> {
    let base = game_dir.join(BACKUP_DIR);
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&base)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("moves.json").is_file())
        .collect();
    dirs.sort();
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
        return Err("nothing to undo: no backup made by gen-ini-check was found".into());
    };
    let mut restored = Vec::new();
    let mut errors = Vec::new();
    for m in &log.moves {
        if !m.to.exists() {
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
