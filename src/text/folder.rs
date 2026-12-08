use crate::{
    game::client_folder::MoveError,
    game::detect::{GeneralsProblem, Origin},
    launcher::app_state::{FolderSource, Game, Validation},
    text::i18n::Language,
    tr,
};

pub fn validation_text(error: Validation, language: Language) -> &'static str {
    use Validation::*;
    match error {
        PathRequired => tr!(language, "Enter your game folder."),
        PathNotAbsolute => tr!(
            language,
            "Enter a full folder path on a local drive, for example C:\\Games\\Zero Hour."
        ),
        DriveRoot => tr!(language, "Select the Zero Hour folder, not a drive root."),
        LinkedPath => tr!(
            language,
            "The game folder path must not pass through file-system links."
        ),
        MissingGameFiles => tr!(
            language,
            "The folder must contain Generals.exe and W3DZH.big."
        ),
        MissingGeneralsFiles => tr!(
            language,
            "The Generals folder must contain INI.big, Textures.big, W3D.big, Terrain.big and Maps.big."
        ),
        NotGenerals(GeneralsProblem::ZeroHourFiles) => tr!(
            language,
            "The folder contains Zero Hour files. Choose the Generals folder."
        ),
        NotGenerals(GeneralsProblem::HoldsZeroHour) => tr!(
            language,
            "The folder contains the Zero Hour folder. Choose the Generals folder."
        ),
        NotGenerals(GeneralsProblem::Missing(file)) => match file {
            "Textures.big" => tr!(language, "The Generals folder is missing Textures.big."),
            "W3D.big" => tr!(language, "The Generals folder is missing W3D.big."),
            "Terrain.big" => tr!(language, "The Generals folder is missing Terrain.big."),
            "Maps.big" => tr!(language, "The Generals folder is missing Maps.big."),
            _ => tr!(language, "The Generals folder is missing INI.big."),
        },
        NoGameSelected => tr!(language, "Switch on at least one game to continue."),
        AntiCheatRequired => tr!(language, "Choose an anti-cheat to continue."),
        AgreementRequired => tr!(language, "Accept the License Agreement to continue."),
        InvalidStage => tr!(language, "This action is not available on this page."),
    }
}

pub fn client_folder_title(language: Language) -> &'static str {
    tr!(language, "Choose the Generals Online client folder")
}

/// Why the Generals Online client folder could not be changed.
pub fn client_folder_error_text(error: &MoveError, language: Language) -> String {
    match error {
        MoveError::GameRunning => tr!(
            language,
            "Close the game before you change the client folder."
        )
        .to_owned(),
        MoveError::NotLocalAbsolute => tr!(
            language,
            "Choose a full folder path on a local drive, for example D:\\Games\\Generals Online."
        )
        .to_owned(),
        MoveError::DriveRoot => tr!(
            language,
            "Choose a folder on the drive, not the drive itself."
        )
        .to_owned(),
        MoveError::WindowsFolder => {
            tr!(language, "Choose a folder outside the Windows folder.").to_owned()
        }
        MoveError::InsideRetail => {
            tr!(language, "Choose a folder outside the game folders.").to_owned()
        }
        MoveError::Overlaps => tr!(
            language,
            "Choose a folder that is not inside the current client folder and does not hold it."
        )
        .to_owned(),
        MoveError::NotEmpty => tr!(
            language,
            "Choose an empty folder. This one holds other files."
        )
        .to_owned(),
        MoveError::LinkedPath => tr!(
            language,
            "The client folder path must not pass through file-system links."
        )
        .to_owned(),
        MoveError::Failed(error) => {
            let summary = tr!(
                language,
                "The client folder could not be moved. The current folder is still used"
            );
            format!("{summary}: {error}")
        }
    }
}

pub fn save_failed_text(error: &std::io::Error, language: Language) -> String {
    let summary = tr!(language, "Could not save your setup");
    format!("{summary}: {error}")
}

/// The icon is a store logo from ui/assets/sources/ (`steam`, `ea`), `disc` for a disc or disc collection, and `folder` otherwise.
/// Store and collection names are product names and stay untranslated.
pub fn folder_source(source: FolderSource, language: Language) -> (&'static str, &'static str) {
    match source {
        FolderSource::Detected(Origin::Steam) => ("Steam", "steam"),
        FolderSource::Detected(Origin::EaApp) => ("EA app", "ea"),
        FolderSource::Detected(Origin::FirstDecade) => ("The First Decade", "disc"),
        FolderSource::Detected(Origin::RetailDisc) => (tr!(language, "Retail disc"), "disc"),
        FolderSource::Detected(Origin::EaRegistry) => (tr!(language, "Windows registry"), "folder"),
        FolderSource::Detected(Origin::Saved) => {
            (tr!(language, "Saved by the old launcher"), "folder")
        }
        FolderSource::Detected(Origin::AppFolder | Origin::CurrentFolder) => {
            (tr!(language, "Launcher folder"), "folder")
        }
        FolderSource::Picked => (tr!(language, "Picked by hand"), "folder"),
    }
}

/// Title of the folder dialog that picks the folder of `game`.
/// Options > Folders "Use detected" when detection finds no usable folder of the game.
pub fn no_detected_folder_text(game: Game, language: Language) -> &'static str {
    match game {
        Game::ZeroHour => tr!(language, "No Zero Hour installation was found."),
        Game::Generals => tr!(language, "No Generals installation was found."),
    }
}

pub fn locate_title(game: Game, language: Language) -> &'static str {
    match game {
        Game::ZeroHour => tr!(language, "Locate Command & Conquer: Generals – Zero Hour"),
        Game::Generals => tr!(language, "Locate Command & Conquer: Generals"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_validation_has_text_in_both_languages() {
        for error in [
            Validation::PathRequired,
            Validation::PathNotAbsolute,
            Validation::DriveRoot,
            Validation::LinkedPath,
            Validation::MissingGameFiles,
            Validation::MissingGeneralsFiles,
            Validation::NoGameSelected,
            Validation::InvalidStage,
        ] {
            let en = validation_text(error, Language::English);
            let de = validation_text(error, Language::German);
            assert!(!en.is_empty() && !de.is_empty());
            assert_ne!(en, de, "{error:?}");
        }
        assert_eq!(
            validation_text(Validation::MissingGameFiles, Language::English),
            "The folder must contain Generals.exe and W3DZH.big."
        );
    }

    #[test]
    fn folder_sources_have_a_name_and_an_icon() {
        let sources = [
            Origin::AppFolder,
            Origin::Saved,
            Origin::EaRegistry,
            Origin::RetailDisc,
            Origin::EaApp,
            Origin::FirstDecade,
            Origin::CurrentFolder,
            Origin::Steam,
        ]
        .map(FolderSource::Detected);
        for source in sources.into_iter().chain([FolderSource::Picked]) {
            let (name, icon) = folder_source(source, Language::German);
            assert!(!name.is_empty(), "{source:?}");
            assert!(
                ["steam", "ea", "disc", "folder"].contains(&icon),
                "{source:?}"
            );
        }
        assert_eq!(
            folder_source(FolderSource::Detected(Origin::Steam), Language::German),
            ("Steam", "steam")
        );
        assert_eq!(
            folder_source(FolderSource::Detected(Origin::EaApp), Language::German),
            ("EA app", "ea")
        );
        assert_eq!(
            folder_source(FolderSource::Picked, Language::English).0,
            "Picked by hand"
        );
        assert_eq!(
            folder_source(
                FolderSource::Detected(Origin::RetailDisc),
                Language::English
            )
            .0,
            "Retail disc"
        );
        // An EA registry folder without disc evidence is not called a disc.
        assert_eq!(
            folder_source(
                FolderSource::Detected(Origin::EaRegistry),
                Language::English
            )
            .0,
            "Windows registry"
        );
    }

    #[test]
    fn each_game_has_its_folder_dialog_title() {
        assert_eq!(
            locate_title(Game::Generals, Language::English),
            "Locate Command & Conquer: Generals"
        );
        assert_eq!(
            locate_title(Game::ZeroHour, Language::English),
            "Locate Command & Conquer: Generals – Zero Hour"
        );
    }
}
