use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    English,
    German,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Welcome,
    Game,
    Review,
    Launcher,
}

/// A saved UX profile, never evidence of a verified or installed game version.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub schema: u32,
    pub prototype_only: bool,
    pub language: Language,
    pub game_directory: String,
}

#[derive(Default, Debug)]
pub struct Session {
    pub stage: Stage,
    pub language: Language,
    pub game_directory: String,
    pub acknowledged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Validation {
    PathRequired,
    PathNotAbsolute,
    MissingGameFiles,
    AcknowledgementRequired,
    InvalidStage,
}

pub fn validate_game(path: &str) -> Result<(), Validation> {
    if path.trim().is_empty() {
        return Err(Validation::PathRequired);
    }
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(Validation::PathNotAbsolute);
    }
    if !path.join("Generals.exe").is_file() || !path.join("W3DZH.big").is_file() {
        return Err(Validation::MissingGameFiles);
    }
    Ok(())
}

impl Session {
    pub fn from_profile(profile: Profile) -> Self {
        Self {
            stage: Stage::Launcher,
            language: profile.language,
            game_directory: profile.game_directory,
            acknowledged: false,
        }
    }
    pub fn next(&mut self) -> Result<(), Validation> {
        self.stage = match self.stage {
            Stage::Welcome => Stage::Game,
            Stage::Game => {
                validate_game(&self.game_directory)?;
                self.acknowledged = false;
                Stage::Review
            }
            _ => return Err(Validation::InvalidStage),
        };
        Ok(())
    }
    pub fn back(&mut self) {
        self.acknowledged = false;
        self.stage = match self.stage {
            Stage::Review => Stage::Game,
            Stage::Game => Stage::Welcome,
            other => other,
        };
    }
    pub fn profile(&self) -> Result<Profile, Validation> {
        if self.stage != Stage::Review {
            return Err(Validation::InvalidStage);
        }
        validate_game(&self.game_directory)?;
        if !self.acknowledged {
            return Err(Validation::AcknowledgementRequired);
        }
        Ok(Profile {
            schema: 1,
            prototype_only: true,
            language: self.language,
            game_directory: self.game_directory.clone(),
        })
    }
    pub fn complete(&mut self) {
        self.stage = Stage::Launcher;
        self.acknowledged = false;
    }
}

/// Only explicitly supplied directories are used. Never writes game files, registry or app data.
/// Create-new prevents overwriting an existing profile, including a symlink to another file.
pub fn save_profile(directory: &Path, profile: &Profile) -> io::Result<()> {
    if !directory.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Profile directory must be absolute",
        ));
    }
    fs::create_dir_all(directory)?;
    let data = serde_json::to_vec_pretty(profile)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(directory.join("prototype-profile.json"))?;
    file.write_all(&data)?;
    file.sync_all()
}

pub fn load_profile(directory: &Path) -> io::Result<Option<Profile>> {
    let path = directory.join("prototype-profile.json");
    let metadata = match fs::metadata(&path) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.len() > 16384 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Profile exceeds size limit",
        ));
    }
    let profile: Profile = serde_json::from_slice(&fs::read(path)?)?;
    if profile.schema != 1 || !profile.prototype_only || profile.game_directory.len() > 8192 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Not a supported prototype profile",
        ));
    }
    Ok(Some(profile))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn game() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Generals.exe"), "inert test fixture").unwrap();
        fs::write(dir.path().join("W3DZH.big"), "inert test fixture").unwrap();
        dir
    }
    #[test]
    fn first_frame_is_setup() {
        assert_eq!(Session::default().stage, Stage::Welcome);
    }
    #[test]
    fn invalid_game_stays_in_setup() {
        let mut s = Session::default();
        s.next().unwrap();
        assert_eq!(s.next(), Err(Validation::PathRequired));
        assert_eq!(s.stage, Stage::Game);
    }
    #[test]
    fn relative_game_is_rejected() {
        assert_eq!(validate_game("."), Err(Validation::PathNotAbsolute));
    }
    #[test]
    fn review_never_installs_automatically() {
        let dir = game();
        let mut s = Session {
            game_directory: dir.path().to_string_lossy().into(),
            ..Default::default()
        };
        s.next().unwrap();
        s.next().unwrap();
        assert_eq!(s.stage, Stage::Review);
        assert_eq!(s.profile(), Err(Validation::AcknowledgementRequired));
    }
    #[test]
    fn back_revokes_acknowledgement() {
        let mut s = Session {
            stage: Stage::Review,
            acknowledged: true,
            ..Default::default()
        };
        s.back();
        assert!(!s.acknowledged);
        assert_eq!(s.stage, Stage::Game);
    }
    #[test]
    fn changing_language_preserves_state() {
        let mut s = Session {
            stage: Stage::Review,
            game_directory: "example".into(),
            acknowledged: true,
            ..Default::default()
        };
        s.language = Language::German;
        assert_eq!(s.stage, Stage::Review);
        assert!(s.acknowledged);
        assert_eq!(s.game_directory, "example");
    }
    #[test]
    fn files_rechecked_at_confirmation() {
        let dir = game();
        let mut s = Session {
            stage: Stage::Review,
            game_directory: dir.path().to_string_lossy().into(),
            acknowledged: true,
            ..Default::default()
        };
        fs::remove_file(dir.path().join("Generals.exe")).unwrap();
        assert_eq!(s.profile(), Err(Validation::MissingGameFiles));
        s.back();
        assert!(!s.acknowledged);
    }
    #[test]
    fn explicit_profile_reopens_launcher_and_does_not_overwrite() {
        let game = game();
        let output = tempfile::tempdir().unwrap();
        let s = Session {
            stage: Stage::Review,
            game_directory: game.path().to_string_lossy().into(),
            acknowledged: true,
            language: Language::German,
        };
        let p = s.profile().unwrap();
        save_profile(output.path(), &p).unwrap();
        assert_eq!(
            save_profile(output.path(), &p).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let loaded = Session::from_profile(load_profile(output.path()).unwrap().unwrap());
        assert_eq!(loaded.stage, Stage::Launcher);
        assert_eq!(loaded.language, Language::German);
        assert_eq!(
            fs::read_to_string(game.path().join("Generals.exe")).unwrap(),
            "inert test fixture"
        );
    }
    #[test]
    fn unsupported_profile_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("prototype-profile.json"),
            r#"{"schema":2,"prototype_only":true,"language":"English","game_directory":"x"}"#,
        )
        .unwrap();
        assert!(load_profile(dir.path()).is_err());
    }
    #[test]
    fn oversized_profile_rejected() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("prototype-profile.json"), vec![b' '; 16385]).unwrap();
        assert!(load_profile(dir.path()).is_err());
    }
}
