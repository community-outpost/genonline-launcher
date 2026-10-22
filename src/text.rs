//! Localised (English and German) strings the Rust side produces. Static UI copy lives in the
//! Slint files; this is only text that depends on runtime values or errors.

use crate::{
    app_state::{Language, Validation},
    detect::Origin,
    process::LaunchError,
    version::PatchStatus,
};

fn pick<'a>(language: Language, en: &'a str, de: &'a str) -> &'a str {
    if language == Language::German { de } else { en }
}

pub fn validation_text(error: Validation, language: Language) -> &'static str {
    use Validation::*;
    match (error, language) {
        (PathRequired, Language::English) => "Enter your game folder.",
        (PathRequired, Language::German) => "Gib deinen Spielordner ein.",
        (PathNotAbsolute, Language::English) => {
            "Enter a full folder path on a local drive, for example C:\\Games\\Zero Hour."
        }
        (PathNotAbsolute, Language::German) => {
            "Gib einen vollständigen Ordnerpfad auf einem lokalen Laufwerk ein, z. B. C:\\Games\\Zero Hour."
        }
        (DriveRoot, Language::English) => "Select the Zero Hour folder, not a drive root.",
        (DriveRoot, Language::German) => "Wähle den Zero-Hour-Ordner, nicht das Laufwerk selbst.",
        (LinkedPath, Language::English) => {
            "The game folder path must not pass through file-system links."
        }
        (LinkedPath, Language::German) => {
            "Der Spielordnerpfad darf keine Dateisystem-Verknüpfungen enthalten."
        }
        (MissingGameFiles, Language::English) => {
            "The folder must contain Generals.exe and W3DZH.big."
        }
        (MissingGameFiles, Language::German) => {
            "Der Ordner muss Generals.exe und W3DZH.big enthalten."
        }
        (AcknowledgementRequired, Language::English) => {
            "Confirm your game folder before continuing."
        }
        (AcknowledgementRequired, Language::German) => "Bestätige zuerst deinen Spielordner.",
        (InvalidStage, Language::English) => "This action is not available on this page.",
        (InvalidStage, Language::German) => "Diese Aktion ist auf dieser Seite nicht verfügbar.",
    }
}

pub fn save_failed_text(error: &std::io::Error, language: Language) -> String {
    let summary = pick(
        language,
        "Could not save your setup",
        "Einrichtung konnte nicht gespeichert werden",
    );
    format!("{summary}: {error}")
}

pub fn launch_error_text(error: &LaunchError, language: Language) -> String {
    match error {
        LaunchError::ExecutableMissing(name) => match language {
            Language::English => format!(
                "{name} was not found in the game folder. Game updates are not part of this build yet."
            ),
            Language::German => format!(
                "{name} wurde im Spielordner nicht gefunden. Spiel-Updates sind in diesem Build noch nicht enthalten."
            ),
        },
        LaunchError::RestartRequired(component) => match language {
            Language::English => format!(
                "Windows must restart before {component} protected play is available. Restart Windows, then reopen Generals Online."
            ),
            Language::German => format!(
                "Windows muss neu gestartet werden, bevor das Spielen mit {component} möglich ist. Starte Windows neu und öffne Generals Online erneut."
            ),
        },
        LaunchError::Spawn(e) => format!(
            "{}: {e}",
            pick(
                language,
                "Failed to launch game",
                "Spiel konnte nicht gestartet werden"
            )
        ),
    }
}

pub fn origin_title(origin: Origin, language: Language) -> &'static str {
    match origin {
        Origin::Steam => "Zero Hour (Steam)",
        Origin::EaApp => pick(language, "Zero Hour (EA app)", "Zero Hour (EA-App)"),
        Origin::EaRegistry => "Zero Hour (EA)",
        Origin::Saved => pick(language, "Zero Hour (saved)", "Zero Hour (gespeichert)"),
        Origin::CurrentFolder | Origin::AppFolder => pick(
            language,
            "Zero Hour (this folder)",
            "Zero Hour (dieser Ordner)",
        ),
    }
}

pub fn origin_tag(origin: Origin, language: Language) -> &'static str {
    match origin {
        Origin::Steam => "Steam",
        Origin::EaApp | Origin::EaRegistry => "EA",
        Origin::Saved => pick(language, "Saved", "Gespeichert"),
        Origin::CurrentFolder | Origin::AppFolder => pick(language, "Folder", "Ordner"),
    }
}

/// `"Version 240117"`, or `"Version —"` when no identity is known.
pub fn version_label(release: Option<&str>) -> String {
    format!("Version {}", release.unwrap_or("—"))
}

/// Text and tone (`green`, `tan`, `danger`) for the executable pill.
pub fn exe_pill(release: Option<&str>, language: Language) -> (String, &'static str) {
    match release {
        Some(v) => (v.to_owned(), "green"),
        None => (
            pick(language, "Not installed", "Nicht installiert").to_owned(),
            "tan",
        ),
    }
}

/// Text and tone for the Community Patch pill.
pub fn patch_pill(status: &PatchStatus, language: Language) -> (String, &'static str) {
    match status {
        PatchStatus::Recognized(v) => (v.clone(), "green"),
        PatchStatus::Missing => (pick(language, "Missing", "Fehlt").to_owned(), "tan"),
        PatchStatus::Unrecognized => (
            pick(language, "Unrecognized", "Nicht erkannt").to_owned(),
            "danger",
        ),
        PatchStatus::VerificationUnavailable => (
            pick(language, "Could not verify", "Nicht prüfbar").to_owned(),
            "tan",
        ),
    }
}

/// The action-bar fact for the Community Patch.
pub fn patch_fact(status: &PatchStatus, language: Language) -> String {
    let name = pick(language, "Community patch", "Community-Patch");
    let (value, _) = patch_pill(status, language);
    match status {
        PatchStatus::Recognized(_) => format!("{name} {value}"),
        _ => format!("{name}: {}", value.to_lowercase()),
    }
}

/// Anti-cheat fact: provider name and whether its files are present.
pub fn anticheat_fact(provider: &str, available: bool, language: Language) -> String {
    let name = if provider.eq_ignore_ascii_case(crate::settings::json::ANTICHEAT_EASY) {
        "Easy Anti-Cheat"
    } else {
        pick(language, "Anti-cheat", "Anti-Cheat")
    };
    if available {
        format!("{name} {}", pick(language, "ready", "bereit"))
    } else {
        format!(
            "{name} {}",
            pick(language, "not installed", "nicht installiert")
        )
    }
}

pub fn play_label(language: Language) -> &'static str {
    pick(language, "Play", "Spielen")
}

pub fn running_label(language: Language) -> &'static str {
    pick(language, "Game running", "Spiel läuft")
}

pub fn running_title(language: Language) -> &'static str {
    pick(language, "Game is running", "Das Spiel läuft")
}

pub fn storage_note(data_dir: Option<&std::path::Path>, language: Language) -> String {
    match data_dir {
        Some(path) => format!(
            "{}: {}",
            pick(language, "Test data folder", "Testdatenordner"),
            path.display()
        ),
        None => String::new(),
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
            Validation::AcknowledgementRequired,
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
    fn launch_errors_are_readable() {
        let missing =
            launch_error_text(&LaunchError::ExecutableMissing("a.exe"), Language::English);
        assert!(missing.starts_with("a.exe was not found"));
        let de = launch_error_text(
            &LaunchError::RestartRequired("EAC".into()),
            Language::German,
        );
        assert!(de.contains("neu gestartet"));
        let spawn = launch_error_text(
            &LaunchError::Spawn(std::io::Error::other("denied")),
            Language::English,
        );
        assert_eq!(spawn, "Failed to launch game: denied");
    }

    #[test]
    fn fact_labels() {
        assert_eq!(version_label(Some("240117")), "Version 240117");
        assert_eq!(version_label(None), "Version —");
        assert_eq!(
            patch_fact(&PatchStatus::Recognized("1.0.1".into()), Language::English),
            "Community patch 1.0.1"
        );
        assert_eq!(
            patch_fact(&PatchStatus::Missing, Language::German),
            "Community-Patch: fehlt"
        );
        assert_eq!(
            patch_fact(&PatchStatus::VerificationUnavailable, Language::English),
            "Community patch: could not verify"
        );
        assert_eq!(
            patch_pill(&PatchStatus::Unrecognized, Language::English).1,
            "danger"
        );
        assert_eq!(exe_pill(None, Language::English).0, "Not installed");
        assert_eq!(
            exe_pill(Some("1"), Language::English),
            ("1".into(), "green")
        );
        assert_eq!(
            anticheat_fact("easyanticheat", true, Language::English),
            "Easy Anti-Cheat ready"
        );
        assert_eq!(
            anticheat_fact("goanticheat", false, Language::German),
            "Anti-Cheat nicht installiert"
        );
    }

    #[test]
    fn candidate_labels_cover_all_origins() {
        for origin in [
            Origin::AppFolder,
            Origin::Saved,
            Origin::EaRegistry,
            Origin::EaApp,
            Origin::CurrentFolder,
            Origin::Steam,
        ] {
            assert!(origin_title(origin, Language::English).starts_with("Zero Hour"));
            assert!(!origin_tag(origin, Language::German).is_empty());
        }
    }

    #[test]
    fn storage_note_only_shows_for_a_data_dir() {
        assert_eq!(storage_note(None, Language::English), "");
        assert!(
            storage_note(Some(std::path::Path::new("C:\\x")), Language::German)
                .starts_with("Testdatenordner")
        );
    }
}
