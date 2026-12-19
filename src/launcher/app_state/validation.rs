use crate::game::detect::{self, DirectoryError, Game, GeneralsProblem};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Validation {
    PathRequired,
    PathNotAbsolute,
    DriveRoot,
    LinkedPath,
    MissingGameFiles,
    /// A Generals folder whose path cannot hold the Generals archives.
    MissingGeneralsFiles,
    /// A Generals folder that is not Generals data, and why.
    NotGenerals(GeneralsProblem),
    /// Games step: no game is set up (none found, or every found one switched off).
    NoGameSelected,
    AntiCheatRequired,
    AgreementRequired,
    InvalidStage,
}

impl From<DirectoryError> for Validation {
    fn from(error: DirectoryError) -> Self {
        match error {
            DirectoryError::Required => Self::PathRequired,
            DirectoryError::NotLocalAbsolute => Self::PathNotAbsolute,
            DirectoryError::DriveRoot => Self::DriveRoot,
            DirectoryError::ReparsePoint => Self::LinkedPath,
            DirectoryError::MissingGameFiles => Self::MissingGameFiles,
            DirectoryError::NotGenerals(problem) => Self::NotGenerals(problem),
        }
    }
}

/// Validates a typed or browsed game folder at setup time, returning the normalised folder.
pub fn validate_game(path: &str) -> Result<PathBuf, Validation> {
    detect::validate_setup_directory(path).map_err(Validation::from)
}

/// Like [`validate_game`] for either game, but a Generals folder without its files reports `MissingGeneralsFiles`.
pub fn validate_setup_game(game: Game, path: &str) -> Result<PathBuf, Validation> {
    match game {
        Game::ZeroHour => validate_game(path),
        Game::Generals => detect::validate_generals_directory(path).map_err(|error| match error {
            DirectoryError::MissingGameFiles | DirectoryError::DriveRoot => {
                Validation::MissingGeneralsFiles
            }
            other => other.into(),
        }),
    }
}

/// Why `folder` cannot be the Generals folder beside the Zero Hour folder `zero_hour`, or `None`
/// when it can. An empty folder is [`Validation::PathRequired`].
pub fn generals_folder_problem(folder: &Path, zero_hour: &Path) -> Option<Validation> {
    let zero_hour = Some(zero_hour).filter(|zero_hour| !zero_hour.as_os_str().is_empty());
    validate_setup_game(Game::Generals, &folder.to_string_lossy())
        .and_then(|real| {
            detect::check_generals_data(&real, zero_hour).map_err(Validation::NotGenerals)
        })
        .err()
}

/// The stored folder of `game` is empty or no longer passes the setup validation, so detection may fill it.
pub fn folder_missing(game: Game, folder: &Path) -> bool {
    folder.as_os_str().is_empty() || validate_setup_game(game, &folder.to_string_lossy()).is_err()
}

#[cfg(test)]
mod tests {
    use crate::launcher::app_state::{Game, Validation, folder_missing, validate_game};
    use std::{fs, path::Path};

    #[test]
    fn only_an_empty_or_unusable_folder_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(folder_missing(Game::Generals, Path::new("")));
        let generals = dir.path().join("Generals");
        assert!(folder_missing(Game::Generals, &generals));
        fs::create_dir_all(&generals).unwrap();
        fs::write(generals.join("generals.exe"), "x").unwrap();
        assert!(folder_missing(Game::Generals, &generals));
        for name in crate::game::detect::GENERALS_DATA_FILES {
            fs::write(generals.join(name), "x").unwrap();
        }
        assert!(!folder_missing(Game::Generals, &generals));
        assert!(folder_missing(Game::ZeroHour, &generals));
    }

    #[test]
    fn relative_game_is_rejected() {
        assert_eq!(validate_game("."), Err(Validation::PathNotAbsolute));
        assert_eq!(
            validate_game("\\\\server\\share"),
            Err(Validation::PathNotAbsolute)
        );
    }

    #[test]
    fn missing_files_and_drive_roots_are_rejected() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            validate_game(&empty.path().to_string_lossy()),
            Err(Validation::MissingGameFiles)
        );
        let root = crate::testutil::drive_root();
        assert_eq!(
            validate_game(&format!("{}{}", root.display(), std::path::MAIN_SEPARATOR)),
            Err(Validation::DriveRoot)
        );
    }
}
