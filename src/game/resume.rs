//! The tasks a launcher self-update stops. The launcher records them in
//! `%LOCALAPPDATA%\genonline\tasks.resume.json` right before it closes for the replacing copy,
//! and the next launcher takes them at start and runs them again. A client install continues
//! from the files and the partial download it left, a client folder move starts over.

use crate::{game::detect::Game, platform::fsutil};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "task", rename_all = "snake_case")]
pub enum Task {
    /// A new-client install, update or repair of the game.
    ClientInstall { game: Game },
    /// A move of the client folder of `game` to `folder`, as the player typed it. Without a game
    /// it moves both, as setup and older launchers ask for.
    ClientFolderMove {
        folder: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        game: Option<Game>,
    },
}

pub fn record(path: &Path, tasks: &[Task]) -> io::Result<()> {
    if tasks.is_empty() {
        return match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    let json = serde_json::to_vec_pretty(tasks).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &json)
}

/// The recorded tasks, and the record removed, so a task that fails again is not run at every
/// start. A damaged record reads as no task.
pub fn take(path: &Path) -> Vec<Task> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let _ = fs::remove_file(path);
    serde_json::from_slice(&bytes).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_tasks_are_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.resume.json");
        let tasks = [
            Task::ClientFolderMove {
                folder: r"D:\Games\genonline".to_owned(),
                game: Some(Game::ZeroHour),
            },
            Task::ClientInstall {
                game: Game::Generals,
            },
        ];
        record(&path, &tasks).unwrap();
        assert_eq!(take(&path), tasks);
        assert!(!path.exists());
        assert!(take(&path).is_empty());
    }

    #[test]
    fn no_task_removes_the_record_and_a_damaged_record_is_no_task() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.resume.json");
        record(
            &path,
            &[Task::ClientInstall {
                game: Game::ZeroHour,
            }],
        )
        .unwrap();
        record(&path, &[]).unwrap();
        assert!(!path.exists());
        record(&path, &[]).unwrap();
        fs::write(&path, "{not json").unwrap();
        assert!(take(&path).is_empty());
        assert!(!path.exists());
    }
}
