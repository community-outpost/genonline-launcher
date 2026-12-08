use crate::{platform::fsutil, text::i18n::Language};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

/// The folder each game was entered as through a junction or symbolic link, which is followed again before each launch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderLinks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero_hour: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generals: Option<PathBuf>,
}

impl FolderLinks {
    pub fn get(&self, game: Game) -> Option<&Path> {
        match game {
            Game::ZeroHour => self.zero_hour.as_deref(),
            Game::Generals => self.generals.as_deref(),
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

const UI_STATE_SCHEMA: u32 = 1;
pub(super) const UI_STATE_LIMIT: u64 = 256 * 1024;

/// A `launcher-ui.json` from before the rail has no game and opens on Zero Hour.
pub use crate::game::detect::Game;

impl Game {
    /// The game's product name, which is not translated.
    pub fn name(self) -> &'static str {
        match self {
            Game::ZeroHour => "Zero Hour",
            Game::Generals => "Generals",
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Game::ZeroHour => 0,
            Game::Generals => 1,
        }
    }

    pub fn from_index(index: i32) -> Self {
        if index == 1 {
            Game::Generals
        } else {
            Game::ZeroHour
        }
    }
}

/// The `ui` object of `settings.launcher.json`, where optional fields keep schema 1 so older launchers still read it, and unknown fields fail closed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiState {
    pub schema: u32,
    pub language: Language,
    /// Added with the game rail, so optional (schema 1 files without it are Zero Hour).
    #[serde(default)]
    pub game: Game,
    /// The Generals folder setup confirmed, as the Zero Hour folder lives in the install store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generals_folder: Option<PathBuf>,
    /// The linked folders setup was given.
    #[serde(default, skip_serializing_if = "FolderLinks::is_empty")]
    pub links: FolderLinks,
}

const UI_KEY: &str = crate::settings::json::UI_KEY;

pub fn load_ui_state(path: &Path) -> io::Result<Option<UiState>> {
    let bytes = match fsutil::read_limited(path, UI_STATE_LIMIT) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut file: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let Some(ui) = file.get_mut(UI_KEY) else {
        return Ok(None);
    };
    let state: UiState = serde_json::from_value(ui.take()).map_err(io::Error::other)?;
    if state.schema != UI_STATE_SCHEMA {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported launcher UI state",
        ));
    }
    Ok(Some(state))
}

/// Saves the language and the rail's game, keeping the Generals folder and the links of a
/// readable file.
pub fn save_ui_state(path: &Path, language: Language, game: Game) -> io::Result<()> {
    let (generals_folder, links) = load_ui_state(path)
        .ok()
        .flatten()
        .map(|state| (state.generals_folder, state.links))
        .unwrap_or_default();
    save_setup_ui_state(path, language, game, generals_folder.as_deref(), &links)
}

/// Writes the whole UI state into the `ui` object, where `None` removes the Generals folder and every other key is kept.
pub fn save_setup_ui_state(
    path: &Path,
    language: Language,
    game: Game,
    generals_folder: Option<&Path>,
    links: &FolderLinks,
) -> io::Result<()> {
    let mut file = match fsutil::read_limited(path, UI_STATE_LIMIT) {
        Ok(bytes) => {
            serde_json::from_slice::<serde_json::Value>(&bytes).map_err(io::Error::other)?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e),
    };
    let state = UiState {
        schema: UI_STATE_SCHEMA,
        language,
        game,
        generals_folder: generals_folder.map(Path::to_path_buf),
        links: links.clone(),
    };
    let object = file
        .as_object_mut()
        .ok_or_else(|| io::Error::other("settings.launcher.json is not an object"))?;
    object.insert(
        UI_KEY.to_owned(),
        serde_json::to_value(&state).map_err(io::Error::other)?,
    );
    let json = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &json)
}

#[cfg(test)]
mod tests {
    use crate::{
        game::paths::AppPaths,
        launcher::app_state::{
            FolderLinks, Game, initial_session_for, load_ui_state, save_setup_ui_state,
            save_ui_state, test_support::updater,
        },
        text::i18n::Language,
    };
    use std::fs;

    #[test]
    fn unsupported_ui_state_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        fs::write(&path, r#"{"ui":{"schema":2,"language":"English"}}"#).unwrap();
        assert!(load_ui_state(&path).is_err());
        fs::write(
            &path,
            r#"{"ui":{"schema":1,"language":"English","extra":1}}"#,
        )
        .unwrap();
        assert!(load_ui_state(&path).is_err());
        // The app ignores it and shows setup in English instead of crashing.
        let paths = AppPaths::with_data_dir(dir.path());
        assert_eq!(
            initial_session_for(&paths, &updater(), Language::English).language,
            Language::English
        );
    }

    #[test]
    fn oversized_ui_state_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        fs::write(&path, vec![b' '; 16385]).unwrap();
        assert!(load_ui_state(&path).is_err());
        assert_eq!(
            load_ui_state(&dir.path().join("missing.json")).unwrap(),
            None
        );
    }

    #[test]
    fn stored_language_names_of_every_version_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        for (name, language) in [
            ("English", Language::English),
            ("German", Language::German),
            ("Russian", Language::Russian),
            ("Arabic", Language::Arabic),
        ] {
            fs::write(
                &path,
                format!(r#"{{"ui":{{"schema":1,"language":"{name}"}}}}"#),
            )
            .unwrap();
            assert_eq!(load_ui_state(&path).unwrap().unwrap().language, language);
        }
        fs::write(&path, r#"{"ui":{"schema":1,"language":"Klingon"}}"#).unwrap();
        assert!(load_ui_state(&path).is_err());
    }

    #[test]
    fn the_selected_game_is_remembered_and_older_files_mean_zero_hour() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        for game in [Game::Generals, Game::ZeroHour] {
            save_ui_state(&path, Language::German, game).unwrap();
            let state = load_ui_state(&path).unwrap().unwrap();
            assert_eq!((state.language, state.game), (Language::German, game));
        }
        // A file from before the rail has no game: Zero Hour.
        fs::write(&path, r#"{"ui":{"schema":1,"language":"Russian"}}"#).unwrap();
        let state = load_ui_state(&path).unwrap().unwrap();
        assert_eq!(
            (state.language, state.game),
            (Language::Russian, Game::ZeroHour)
        );
        // An unknown game fails closed like an unknown language.
        fs::write(
            &path,
            r#"{"ui":{"schema":1,"language":"English","game":"Kane"}}"#,
        )
        .unwrap();
        assert!(load_ui_state(&path).is_err());
        assert_eq!(Game::from_index(Game::Generals.index()), Game::Generals);
        assert_eq!(Game::from_index(7), Game::ZeroHour);
    }

    #[test]
    fn every_language_survives_a_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        for language in Language::ALL {
            save_ui_state(&path, language, Game::ZeroHour).unwrap();
            assert_eq!(load_ui_state(&path).unwrap().unwrap().language, language);
        }
    }

    #[test]
    fn launcher_ui_json_of_older_versions_still_reads_and_new_fields_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher-ui.json");
        // An older file: no Generals folder.
        fs::write(
            &path,
            r#"{"ui":{"schema":1,"language":"German","game":"Generals"}}"#,
        )
        .unwrap();
        let state = load_ui_state(&path).unwrap().unwrap();
        assert_eq!(state.generals_folder, None);
        assert_eq!(state.game, Game::Generals);
        // Without a Generals folder the file keeps the older shape (an older launcher reads it).
        save_ui_state(&path, Language::German, Game::ZeroHour).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("generals_folder"), "{text}");
        // The new field round-trips.
        let folder = dir.path().join("Command and Conquer Generals");
        save_setup_ui_state(
            &path,
            Language::Russian,
            Game::Generals,
            Some(&folder),
            &FolderLinks::default(),
        )
        .unwrap();
        let state = load_ui_state(&path).unwrap().unwrap();
        assert_eq!(
            (state.language, state.game, state.generals_folder.as_deref()),
            (Language::Russian, Game::Generals, Some(folder.as_path()))
        );
        save_ui_state(&path, Language::English, Game::ZeroHour).unwrap();
        let state = load_ui_state(&path).unwrap().unwrap();
        assert_eq!(state.generals_folder.as_deref(), Some(folder.as_path()));
        assert_eq!(state.game, Game::ZeroHour);
        // A field from a future version fails closed through `deny_unknown_fields`.
        fs::write(
            &path,
            r#"{"ui":{"schema":1,"language":"English","generals_folder":"C:\\G","future":true}}"#,
        )
        .unwrap();
        assert!(load_ui_state(&path).is_err());
    }
}
