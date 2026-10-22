//! Localised (English and German) strings the Rust side produces. Static UI copy lives in the
//! Slint files; this is only text that depends on runtime values or errors.

use crate::{
    app_state::{Language, Validation},
    detect::Origin,
    eac::{EacError, EacStatus},
    main_page::{FailureStage, MainPage, Network, Offer, Primary, Secondary, Update, View},
    process::LaunchError,
    updater::UpdateError,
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

/// `x.x` megabytes with the language's decimal separator.
pub fn format_mb(bytes: u64, language: Language) -> String {
    #[allow(clippy::cast_precision_loss)]
    let text = format!("{:.1}", bytes as f64 / 1024.0 / 1024.0);
    if language == Language::German {
        text.replace('.', ",")
    } else {
        text
    }
}

/// Everything the action bar shows for the current page state.
#[derive(Clone, Debug, PartialEq)]
pub struct HomeText {
    /// Bold status line ("Update available · version 240117").
    pub title: String,
    pub detail: String,
    /// `muted` | `tan` | `danger`.
    pub detail_tone: &'static str,
    /// The thin progress line, 0..=1, while downloading or installing.
    pub progress: Option<f32>,
    pub primary: String,
    pub primary_enabled: bool,
    /// The link under the button; empty when there is none.
    pub secondary: String,
    pub secondary_enabled: bool,
}

fn version_suffix(offer: Option<&Offer>) -> String {
    offer
        .filter(|o| !o.version.is_empty())
        .map(|o| format!(" {}", o.version))
        .unwrap_or_default()
}

/// The action bar text for the page state (spec 13.4 rows "Update available", "Updating",
/// "Ready", "Ready, update service down", "Ready, offline", "Game running").
pub fn home_text(page: &MainPage, language: Language) -> HomeText {
    let (primary, primary_enabled) = page.primary();
    let (secondary, secondary_enabled) = page.secondary();
    let busy = |en: &str, de: &str| pick(language, en, de).to_owned();
    let mut text = HomeText {
        title: String::new(),
        detail: String::new(),
        detail_tone: "muted",
        progress: None,
        primary: match primary {
            Primary::Play => play_label(language).to_owned(),
            Primary::PlayOffline => play_offline_label(language).to_owned(),
            Primary::Update => busy("Update and play", "Aktualisieren und spielen"),
            Primary::Retry => busy("Retry update", "Update wiederholen"),
            Primary::Restore => busy("Restore installation", "Installation wiederherstellen"),
            Primary::Busy => match &page.update {
                _ if page.game_running => running_label(language).to_owned(),
                Update::Downloading { .. } => busy("Downloading…", "Wird geladen…"),
                Update::Verifying(_) => busy("Verifying…", "Wird geprüft…"),
                Update::WaitingForPermission(_) => busy("Waiting…", "Warte…"),
                _ => busy("Installing…", "Wird installiert…"),
            },
        },
        primary_enabled,
        secondary: match secondary {
            Secondary::None => String::new(),
            Secondary::PlayWithoutUpdating => busy("Play without updating", "Ohne Update spielen"),
            Secondary::Cancel => busy("Cancel download", "Download abbrechen"),
            Secondary::PlayAnyway => busy("Play anyway", "Trotzdem spielen"),
        },
        secondary_enabled,
    };
    if page.game_running {
        text.title = running_title(language).to_owned();
        return text;
    }
    let repair = page.update.offer().is_some_and(|o| o.repair);
    match &page.update {
        Update::Idle => {}
        Update::UpToDate => {
            if page.network != Network::Unavailable {
                text.detail = busy(
                    "Generals Online is up to date",
                    "Generals Online ist auf dem neuesten Stand",
                );
            }
        }
        Update::Checking => {
            text.title = busy("Checking for updates…", "Suche nach Updates…");
            text.detail = busy(
                "Comparing your installation with the latest release",
                "Deine Installation wird mit der neuesten Version verglichen",
            );
        }
        Update::ServiceUnavailable => {
            text.detail = busy(
                "The update service is unavailable; you can still launch the game",
                "Der Update-Dienst ist nicht erreichbar; du kannst trotzdem spielen",
            );
            text.detail_tone = "tan";
        }
        Update::Available(offer) => {
            text.title = match language {
                Language::English => format!("Update available · version {}", offer.version),
                Language::German => format!("Update verfügbar · Version {}", offer.version),
            };
            text.detail = match language {
                Language::English => format!("{} MB download", format_mb(offer.size, language)),
                Language::German => format!("{} MB Download", format_mb(offer.size, language)),
            };
        }
        Update::Downloading {
            offer,
            received,
            total,
        } => {
            let version = version_suffix(Some(offer));
            #[allow(clippy::cast_precision_loss)]
            let fraction = if *total > 0 {
                (*received as f64 / *total as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            #[allow(clippy::cast_possible_truncation)]
            let percent = (fraction * 100.0).floor() as u32;
            text.title = match (language, repair) {
                (Language::English, false) => format!("Downloading update{version} · {percent}%"),
                (Language::German, false) => format!("Update{version} wird geladen · {percent}%"),
                (Language::English, true) => format!("Repair: downloading{version} · {percent}%"),
                (Language::German, true) => format!("Reparatur: Download{version} · {percent}%"),
            };
            text.detail = if *total == 0 {
                busy("Starting the download…", "Download wird gestartet…")
            } else {
                match language {
                    Language::English => format!(
                        "{} of {} MB",
                        format_mb(*received, language),
                        format_mb(*total, language)
                    ),
                    Language::German => format!(
                        "{} von {} MB",
                        format_mb(*received, language),
                        format_mb(*total, language)
                    ),
                }
            };
            #[allow(clippy::cast_possible_truncation)]
            {
                text.progress = Some(fraction as f32);
            }
        }
        Update::Verifying(offer) => {
            let version = version_suffix(Some(offer));
            text.title = match language {
                Language::English => format!("Verifying update{version}…"),
                Language::German => format!("Update{version} wird geprüft…"),
            };
            text.detail = busy(
                "Checking the download and unpacking it",
                "Der Download wird geprüft und entpackt",
            );
            text.progress = Some(1.0);
        }
        Update::WaitingForPermission(_) => {
            text.title = busy("Waiting for permission", "Warte auf Freigabe");
            text.detail = busy(
                "Confirm the Windows prompt to install the update",
                "Bestätige die Windows-Abfrage, um das Update zu installieren",
            );
            text.detail_tone = "tan";
            text.progress = Some(1.0);
        }
        Update::Applying(_) => {
            text.title = busy("Installing update", "Update wird installiert");
            text.detail = busy(
                "The launcher restarts when the update is installed",
                "Der Launcher startet nach der Installation neu",
            );
            text.progress = Some(1.0);
        }
        Update::Failed {
            message,
            stage,
            restored,
            ..
        } => {
            text.title = match (stage, restored) {
                (FailureStage::Prepare, _) => busy(
                    "Update failed · nothing was changed",
                    "Update fehlgeschlagen · nichts wurde geändert",
                ),
                (FailureStage::Install, true) => busy(
                    "Update failed · installation restored",
                    "Update fehlgeschlagen · Installation wiederhergestellt",
                ),
                (FailureStage::Install, false) => busy("Update failed", "Update fehlgeschlagen"),
            };
            text.detail = if message.is_empty() {
                busy(
                    "An interrupted update was undone. Try again.",
                    "Ein unterbrochenes Update wurde rückgängig gemacht. Versuche es erneut.",
                )
            } else {
                message.clone()
            };
            text.detail_tone = "danger";
        }
        Update::RecoveryNeeded => {
            text.title = busy("An update was interrupted", "Ein Update wurde unterbrochen");
            text.detail = busy(
                "Restore your installation before playing online",
                "Stelle deine Installation wieder her, bevor du online spielst",
            );
            text.detail_tone = "tan";
        }
    }
    // The offline note shows when the update part has nothing to say.
    if text.detail.is_empty() && page.network == Network::Unavailable {
        text.detail = offline_detail(language).to_owned();
        text.detail_tone = "tan";
    }
    text
}

/// A short sentence for an update error, shown in the action bar.
pub fn update_error_text(error: &UpdateError, language: Language) -> String {
    match error {
        UpdateError::ManifestUnavailable(_) | UpdateError::InvalidManifest(_) => pick(
            language,
            "The update service is unavailable. Try again later.",
            "Der Update-Dienst ist nicht erreichbar. Versuche es später erneut.",
        )
        .to_owned(),
        UpdateError::Download(_) => pick(
            language,
            "The update could not be downloaded. Check your connection and try again.",
            "Das Update konnte nicht geladen werden. Prüfe deine Verbindung und versuche es erneut.",
        )
        .to_owned(),
        UpdateError::Verification(_) => pick(
            language,
            "The download was damaged (size or checksum mismatch). Try again.",
            "Der Download war beschädigt (Größe oder Prüfsumme falsch). Versuche es erneut.",
        )
        .to_owned(),
        UpdateError::UnsafeArchive(_) | UpdateError::UnsafePath(_) => pick(
            language,
            "The update was rejected because it would write outside the game folders.",
            "Das Update wurde abgelehnt, weil es außerhalb der Spielordner schreiben würde.",
        )
        .to_owned(),
        UpdateError::GameRunning => pick(
            language,
            "Close Zero Hour before updating.",
            "Schließe Zero Hour vor dem Update.",
        )
        .to_owned(),
        UpdateError::UacCancelled => pick(
            language,
            "Administrator permission was declined. The update was not installed.",
            "Die Administratorfreigabe wurde abgelehnt. Das Update wurde nicht installiert.",
        )
        .to_owned(),
        UpdateError::Busy => pick(
            language,
            "Another update is being installed.",
            "Ein anderes Update wird gerade installiert.",
        )
        .to_owned(),
        UpdateError::Cancelled => pick(language, "Cancelled.", "Abgebrochen.").to_owned(),
        other => format!(
            "{}: {other}",
            pick(
                language,
                "The update could not be installed",
                "Das Update konnte nicht installiert werden"
            )
        ),
    }
}

/// The helper's English failure message from the previous run, introduced in the language.
pub fn helper_failure_text(message: &str, language: Language) -> String {
    format!(
        "{}: {message}",
        pick(
            language,
            "The update could not be installed",
            "Das Update konnte nicht installiert werden"
        )
    )
}

/// The Troubleshooting "Repair installation" result line.
pub fn repair_unavailable_text(language: Language) -> &'static str {
    pick(
        language,
        "Repair is not available while the game runs or an update is being installed.",
        "Die Reparatur ist nicht möglich, solange das Spiel läuft oder ein Update installiert wird.",
    )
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
            "The Easy Anti-Cheat setup is not available.",
            "Das Easy-Anti-Cheat-Setup ist nicht verfügbar.",
        )
        .to_owned(),
        EacError::SetupDownload(_) => pick(
            language,
            "The Easy Anti-Cheat setup could not be downloaded. Check your connection and try again.",
            "Das Easy-Anti-Cheat-Setup konnte nicht geladen werden. Prüfe deine Verbindung und versuche es erneut.",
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

    #[test]
    fn update_states_have_their_action_bar_text() {
        use crate::main_page::Event;
        let mut page = MainPage {
            network: Network::Online,
            update: Update::Available(Offer {
                version: "240214".into(),
                size: 3 * 1024 * 1024 + 300 * 1024,
                repair: false,
            }),
            ..MainPage::default()
        };
        let text = home_text(&page, Language::German);
        assert_eq!(text.title, "Update verfügbar · Version 240214");
        assert_eq!(text.detail, "3,3 MB Download");
        assert_eq!(text.primary, "Aktualisieren und spielen");
        assert_eq!(text.secondary, "Ohne Update spielen");
        page.reduce(Event::UpdateRequested);
        page.reduce(Event::UpdateProgress(
            crate::updater::Progress::Downloading {
                received: 1024 * 1024,
                total: 4 * 1024 * 1024,
            },
        ));
        let text = home_text(&page, Language::English);
        assert_eq!(text.title, "Downloading update 240214 · 25%");
        assert_eq!(text.detail, "1.0 of 4.0 MB");
        assert_eq!(text.progress, Some(0.25));
        assert_eq!(
            (text.primary.as_str(), text.primary_enabled),
            ("Downloading…", false)
        );
        assert_eq!(text.secondary, "Cancel download");
        page.update = Update::UpToDate;
        assert_eq!(
            home_text(&page, Language::English).detail,
            "Generals Online is up to date"
        );
        page.network = Network::Unavailable;
        let offline = home_text(&page, Language::English);
        assert_eq!(offline.primary, "Play offline");
        assert_eq!(offline.detail, offline_detail(Language::English));
    }

    #[test]
    fn update_errors_read_as_sentences() {
        assert!(
            update_error_text(&UpdateError::UacCancelled, Language::English).contains("declined")
        );
        assert!(
            update_error_text(&UpdateError::Verification("x".into()), Language::German)
                .contains("beschädigt")
        );
        assert_eq!(format_mb(1_572_864, Language::German), "1,5");
    }
}
