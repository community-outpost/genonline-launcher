//! Localised (English and German) strings the Rust side produces. Static UI copy lives in the
//! Slint files; this is only text that depends on runtime values or errors.

use crate::{
    app_state::{Language, Validation},
    detect::Origin,
    eac::{EacError, EacStatus},
    main_page::{MainPage, Network, View},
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

/// The startup notice while a Windows restart is pending (spec 7).
pub fn restart_notice(component: &str, language: Language) -> String {
    match language {
        Language::English => format!(
            "Restart Windows to finish {component} setup. EAC-protected play is unavailable until then."
        ),
        Language::German => format!(
            "Starte Windows neu, um die Einrichtung von {component} abzuschließen. Das Spielen mit EAC-Schutz ist bis dahin nicht möglich."
        ),
    }
}

/// `N0` grouping: `1,234` in English, `1.234` in German. Negative counts show as zero.
pub fn format_count(value: i32, language: Language) -> String {
    let digits = value.max(0).to_string();
    let separator = pick(language, ",", ".");
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push_str(separator);
        }
        out.push(ch);
    }
    out
}

pub fn players_online(players: i32, language: Language) -> String {
    format!(
        "{} {}",
        format_count(players, language),
        pick(language, "players online", "Spieler online")
    )
}

/// The message that replaces the stats line while the page is not online (spec 13.4).
pub fn home_note(view: View, language: Language) -> &'static str {
    match view {
        View::Online => "",
        View::Checking => pick(language, "Checking network…", "Netzwerk wird geprüft…"),
        View::Unavailable => pick(
            language,
            "Server unavailable · retrying automatically",
            "Server nicht erreichbar · neuer Versuch automatisch",
        ),
        View::GameRunning => pick(
            language,
            "Game is running · close the game to use the launcher",
            "Das Spiel läuft · schließe das Spiel, um den Launcher zu nutzen",
        ),
    }
}

/// Shown under the status block when Play launches offline.
pub fn offline_detail(language: Language) -> &'static str {
    pick(
        language,
        "Online services are unavailable; single-player remains available",
        "Online-Dienste sind nicht verfügbar; der Einzelspielermodus bleibt verfügbar",
    )
}

pub fn play_offline_label(language: Language) -> &'static str {
    pick(language, "Play offline", "Offline spielen")
}

/// The Play button label for the current page state.
pub fn play_button_label(page: &MainPage, language: Language) -> &'static str {
    if page.game_running {
        running_label(language)
    } else if page.network == Network::Unavailable {
        play_offline_label(language)
    } else {
        play_label(language)
    }
}

/// A diagnostics row: detail, status label and tone (`green` | `tan`).
pub type DiagText = (String, &'static str, &'static str);

fn checking_row(language: Language) -> DiagText {
    (
        pick(language, "Checking the service…", "Dienst wird geprüft…").to_owned(),
        pick(language, "Checking", "Wird geprüft"),
        "tan",
    )
}

/// Diagnostics "Network connection" row.
pub fn network_row(page: &MainPage, language: Language) -> DiagText {
    match (&page.network, &page.protocol_label, page.latency_ms) {
        (Network::Online, Some(label), Some(ms)) => (
            format!("{label} · {ms} ms"),
            pick(language, "Connected", "Verbunden"),
            "green",
        ),
        (Network::Unavailable, ..) => (
            pick(
                language,
                "The service did not answer; retrying automatically",
                "Der Dienst antwortet nicht; neuer Versuch automatisch",
            )
            .to_owned(),
            pick(language, "Unavailable", "Nicht erreichbar"),
            "tan",
        ),
        _ => checking_row(language),
    }
}

/// Diagnostics "Anti-cheat service" row; `None` while the check is still running.
pub fn eac_row(status: Option<&EacStatus>, language: Language) -> DiagText {
    let Some(status) = status else {
        return checking_row(language);
    };
    let (detail, label, tone) = match status {
        EacStatus::Installed => (
            pick(
                language,
                "Installed for Generals Online.",
                "Für Generals Online installiert.",
            )
            .to_owned(),
            pick(language, "Installed", "Installiert"),
            "green",
        ),
        EacStatus::NotInstalled => (
            pick(
                language,
                "Not installed for Generals Online.",
                "Für Generals Online nicht installiert.",
            )
            .to_owned(),
            pick(language, "Not installed", "Nicht installiert"),
            "tan",
        ),
        EacStatus::NotInstalledNoSetup => (
            pick(
                language,
                "Not installed. Setup will be downloaded when needed.",
                "Nicht installiert. Das Setup wird bei Bedarf geladen.",
            )
            .to_owned(),
            pick(language, "Not installed", "Nicht installiert"),
            "tan",
        ),
        EacStatus::RestartRequired { component } => (
            match language {
                Language::English => format!("Restart Windows to finish {component} setup."),
                Language::German => {
                    format!("Starte Windows neu, um die Einrichtung von {component} abzuschließen.")
                }
            },
            pick(language, "Restart required", "Neustart nötig"),
            "tan",
        ),
        EacStatus::CheckTimedOut => (
            pick(
                language,
                "The service check timed out. Reopen Options to retry.",
                "Die Prüfung des Dienstes hat zu lange gedauert. Öffne die Optionen erneut.",
            )
            .to_owned(),
            pick(language, "Unknown", "Unbekannt"),
            "tan",
        ),
        EacStatus::CheckFailed => (
            pick(
                language,
                "Unable to check the service. Reopen Options to retry.",
                "Der Dienst konnte nicht geprüft werden. Öffne die Optionen erneut.",
            )
            .to_owned(),
            pick(language, "Unknown", "Unbekannt"),
            "tan",
        ),
    };
    (detail, label, tone)
}

/// The Install / Repair button label and whether it can be clicked: not while the state is
/// unknown, a restart is pending or a change is running.
pub fn eac_action(
    status: Option<&EacStatus>,
    busy: bool,
    language: Language,
) -> (&'static str, bool) {
    if busy {
        return (pick(language, "Working…", "Wird ausgeführt…"), false);
    }
    match status {
        Some(EacStatus::Installed | EacStatus::CheckTimedOut | EacStatus::CheckFailed) => {
            (pick(language, "Repair", "Reparieren"), true)
        }
        Some(EacStatus::NotInstalled | EacStatus::NotInstalledNoSetup) => {
            (pick(language, "Install", "Installieren"), true)
        }
        Some(EacStatus::RestartRequired { .. }) => {
            (pick(language, "Restart required", "Neustart nötig"), false)
        }
        None => (pick(language, "Install", "Installieren"), false),
    }
}

pub fn eac_error_text(error: &EacError, language: Language) -> String {
    match error {
        EacError::GameRunning => pick(
            language,
            "Close Zero Hour before changing Easy Anti-Cheat.",
            "Schließe Zero Hour, bevor du Easy Anti-Cheat änderst.",
        )
        .to_owned(),
        EacError::UacCancelled => pick(
            language,
            "Cancelled. Administrator permission is needed to change Easy Anti-Cheat.",
            "Abgebrochen. Zum Ändern von Easy Anti-Cheat sind Administratorrechte nötig.",
        )
        .to_owned(),
        EacError::SetupMissing => pick(
            language,
            "The Easy Anti-Cheat setup is not available yet. It arrives with game updates, which this build does not include.",
            "Das Easy-Anti-Cheat-Setup ist noch nicht verfügbar. Es kommt mit den Spiel-Updates, die dieser Build noch nicht enthält.",
        )
        .to_owned(),
        EacError::NotVerified => pick(
            language,
            "Setup finished, but the service state could not be verified. Reopen Options to check again.",
            "Das Setup ist beendet, der Dienstzustand konnte aber nicht bestätigt werden. Öffne die Optionen erneut.",
        )
        .to_owned(),
        other => format!(
            "{}: {other}",
            pick(
                language,
                "Easy Anti-Cheat change failed",
                "Easy-Anti-Cheat-Änderung fehlgeschlagen"
            )
        ),
    }
}

pub fn eac_done_text(status: &EacStatus, language: Language) -> &'static str {
    match status {
        EacStatus::RestartRequired { .. } => pick(
            language,
            "Restart Windows to finish Easy Anti-Cheat setup.",
            "Starte Windows neu, um die Einrichtung von Easy Anti-Cheat abzuschließen.",
        ),
        _ => pick(
            language,
            "Easy Anti-Cheat is up to date.",
            "Easy Anti-Cheat ist auf dem neuesten Stand.",
        ),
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

    #[test]
    fn counts_use_the_language_grouping() {
        assert_eq!(format_count(0, Language::English), "0");
        assert_eq!(format_count(999, Language::English), "999");
        assert_eq!(format_count(1234, Language::English), "1,234");
        assert_eq!(format_count(1_234_567, Language::German), "1.234.567");
        assert_eq!(format_count(-5, Language::English), "0");
        assert_eq!(players_online(412, Language::German), "412 Spieler online");
    }

    #[test]
    fn home_states_have_spec_copy() {
        assert_eq!(
            home_note(View::Checking, Language::English),
            "Checking network…"
        );
        assert_eq!(
            home_note(View::Unavailable, Language::English),
            "Server unavailable · retrying automatically"
        );
        assert_eq!(
            home_note(View::GameRunning, Language::English),
            "Game is running · close the game to use the launcher"
        );
        assert_eq!(home_note(View::Online, Language::German), "");
        let mut page = MainPage::default();
        assert_eq!(play_button_label(&page, Language::English), "Play");
        page.network = Network::Unavailable;
        assert_eq!(play_button_label(&page, Language::English), "Play offline");
        page.game_running = true;
        assert_eq!(play_button_label(&page, Language::German), "Spiel läuft");
    }

    #[test]
    fn eac_rows_and_actions_cover_every_status() {
        let restart = EacStatus::RestartRequired {
            component: "Easy Anti-Cheat".into(),
        };
        for status in [
            EacStatus::Installed,
            EacStatus::NotInstalled,
            EacStatus::NotInstalledNoSetup,
            restart.clone(),
            EacStatus::CheckTimedOut,
            EacStatus::CheckFailed,
        ] {
            for language in [Language::English, Language::German] {
                let (detail, label, tone) = eac_row(Some(&status), language);
                assert!(!detail.is_empty() && !label.is_empty());
                assert!(tone == "green" || tone == "tan");
                assert!(!eac_action(Some(&status), false, language).0.is_empty());
                assert!(!eac_done_text(&status, language).is_empty());
            }
        }
        let action = |status: &EacStatus| eac_action(Some(status), false, Language::English);
        assert_eq!(action(&EacStatus::Installed), ("Repair", true));
        assert_eq!(action(&EacStatus::NotInstalled), ("Install", true));
        assert!(!action(&restart).1);
        assert!(!eac_action(Some(&EacStatus::Installed), true, Language::English).1);
        assert!(!eac_action(None, false, Language::English).1);
        assert!(
            eac_error_text(&EacError::UacCancelled, Language::English).starts_with("Cancelled")
        );
        assert!(eac_error_text(&EacError::ExitCode(5), Language::English).contains("exit code 5"));
    }

    #[test]
    fn network_row_reports_protocol_and_latency() {
        let mut page = MainPage::default();
        assert_eq!(network_row(&page, Language::English).1, "Checking");
        page.network = Network::Online;
        page.protocol_label = Some("HTTP/2.0 · primary".into());
        page.latency_ms = Some(83);
        let (detail, status, tone) = network_row(&page, Language::English);
        assert_eq!(detail, "HTTP/2.0 · primary · 83 ms");
        assert_eq!((status, tone), ("Connected", "green"));
        page.network = Network::Unavailable;
        assert_eq!(network_row(&page, Language::English).2, "tan");
    }
}
