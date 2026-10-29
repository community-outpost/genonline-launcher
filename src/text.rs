//! Localised (English and German) strings the Rust side produces. Static UI copy lives in the
//! Slint files; this is only text that depends on runtime values or errors.

use crate::{
    app_state::{Language, Validation},
    detect::Origin,
    eac::{EacError, EacStatus},
    main_page::{
        FailureStage, MainPage, Network, Offer, Primary, RuntimeStage, RuntimeState, Secondary,
        Update, View,
    },
    process::LaunchError,
    selfupdate::Notice,
    updater::UpdateError,
    vcruntime::{RuntimeOutcome, RuntimeReport, RuntimeStatus},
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
        LaunchError::InvalidClientExe(name) => match language {
            Language::English => format!(
                "\"{name}\" in launcher.json is not a valid client executable. Use a plain file name ending in .exe."
            ),
            Language::German => format!(
                "\"{name}\" in launcher.json ist keine gültige Client-Programmdatei. Verwende einen einfachen Dateinamen mit der Endung .exe."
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

/// The installed release for the version picker (`"240117"`), or `"—"` when none is known.
pub fn release_label(release: Option<&str>) -> String {
    release.unwrap_or("—").to_owned()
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

/// The play-bar fact for the Community Patch (`"Patch 1.0.1"`).
pub fn patch_fact(status: &PatchStatus, language: Language) -> String {
    let name = "Patch";
    let (value, _) = patch_pill(status, language);
    match status {
        PatchStatus::Recognized(_) => format!("{name} {value}"),
        _ => format!("{name}: {}", value.to_lowercase()),
    }
}

/// The play-bar fact when the Community Patch needs a repair (spec 6.1: "Repair recommended"):
/// shown in the warning tone. Only Missing and Unrecognized recommend a repair.
pub fn patch_repair_fact(status: &PatchStatus, language: Language) -> String {
    let state = match (status, language) {
        (PatchStatus::Unrecognized, Language::English) => "unrecognized",
        (PatchStatus::Unrecognized, Language::German) => "unbekannt",
        (_, Language::English) => "missing",
        (_, Language::German) => "fehlt",
    };
    match language {
        Language::English => format!("Patch {state} \u{b7} repair recommended"),
        // "ratsam" keeps the play-bar fact inside the bar next to the anti-cheat fact.
        Language::German => format!("Patch {state} \u{b7} Reparatur ratsam"),
    }
}

/// The play-bar patch fact and whether it is a warning: the repair recommendation when
/// `repair_recommended`, else the plain status.
pub fn patch_fact_view(
    status: &PatchStatus,
    repair_recommended: bool,
    language: Language,
) -> (String, bool) {
    if repair_recommended {
        (patch_repair_fact(status, language), true)
    } else {
        (patch_fact(status, language), false)
    }
}

/// Anti-cheat fact of the play bar: a short "Anti-cheat" (shown with a check) when its files are
/// present, else the provider and what is missing.
pub fn anticheat_fact(provider: &str, available: bool, language: Language) -> String {
    let name = if provider.eq_ignore_ascii_case(crate::settings::json::ANTICHEAT_EASY) {
        "Easy Anti-Cheat"
    } else {
        pick(language, "Anti-cheat", "Anti-Cheat")
    };
    if available {
        pick(language, "Anti-cheat", "Anti-Cheat").to_owned()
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

/// The launcher self-update notice in the hero (empty hides it). The version is shown short
/// (`1.0.14` for `1.0.14.0`).
pub fn launcher_update_notice(notice: &Notice, language: Language) -> String {
    let de = language == Language::German;
    match notice {
        Notice::None => String::new(),
        Notice::Available(v) if de => {
            format!(
                "Launcher-Update {} verfügbar · Neu starten zum Aktualisieren",
                v.short()
            )
        }
        Notice::Available(v) => {
            format!(
                "Launcher update {} available · Restart to update",
                v.short()
            )
        }
        Notice::Downloading { version, percent } if de => {
            format!(
                "Launcher-Update {} wird geladen · {percent} %",
                version.short()
            )
        }
        Notice::Downloading { version, percent } => {
            format!(
                "Downloading launcher update {} · {percent}%",
                version.short()
            )
        }
        Notice::Verifying(v) if de => format!("Launcher-Update {} wird geprüft…", v.short()),
        Notice::Verifying(v) => format!("Checking launcher update {}…", v.short()),
        Notice::Starting(_) if de => "Launcher wird zum Aktualisieren neu gestartet…".to_owned(),
        Notice::Starting(_) => "Restarting to update the launcher…".to_owned(),
        Notice::Failed(_) if de => "Launcher-Update fehlgeschlagen · Erneut versuchen".to_owned(),
        Notice::Failed(_) => "Launcher update failed · Try again".to_owned(),
    }
}

/// The live pill of the hero when there are no counters to show (spec 13.4); empty hides it.
pub fn home_note(view: View, language: Language) -> &'static str {
    match view {
        View::Online | View::GameRunning => "",
        View::Checking => pick(language, "Checking…", "Wird geprüft…"),
        View::Unavailable => pick(
            language,
            "Online services unavailable",
            "Online-Dienste nicht verfügbar",
        ),
    }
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

/// Everything the play bar shows for the current page state.
#[derive(Clone, Debug, PartialEq)]
pub struct HomeText {
    /// The bold status line on the right of the play bar ("Ready to play", "17.6 of 28.3 MB").
    pub status: String,
    /// A second line under the status for states that need an explanation (failures, the UAC
    /// prompt, an interrupted update); empty otherwise.
    pub note: String,
    /// `muted` | `tan` | `danger`.
    pub note_tone: &'static str,
    /// The progress fill of the primary button, 0..=1, while downloading or installing.
    pub progress: Option<f32>,
    /// The primary button label (also the progress button label while busy).
    pub primary: String,
    pub primary_enabled: bool,
    /// The secondary action ("Play without updating", "Cancel download"); empty when there is
    /// none.
    pub secondary: String,
    pub secondary_enabled: bool,
    /// The secondary action is "Cancel download": the progress button offers it on hover.
    pub cancel: bool,
}

fn version_suffix(offer: Option<&Offer>) -> String {
    offer
        .filter(|o| !o.version.is_empty())
        .map(|o| format!(" {}", o.version))
        .unwrap_or_default()
}

/// Download progress as a 0..=1 fraction and a whole percentage.
fn download_fraction(received: u64, total: u64) -> (f64, u32) {
    #[allow(clippy::cast_precision_loss)]
    let fraction = if total > 0 {
        (received as f64 / total as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let percent = (fraction * 100.0).floor() as u32;
    (fraction, percent)
}

/// The play bar text for the page state (spec 13.4 rows "Update available", "Updating",
/// "Ready", "Ready, update service down", "Ready, offline", "Game running").
pub fn home_text(page: &MainPage, language: Language) -> HomeText {
    let (primary, primary_enabled) = page.primary();
    let (secondary, secondary_enabled) = page.secondary();
    let busy = |en: &str, de: &str| pick(language, en, de).to_owned();
    let repair = page.update.offer().is_some_and(|o| o.repair);
    let mut text = HomeText {
        status: String::new(),
        note: String::new(),
        note_tone: "muted",
        progress: None,
        primary: match primary {
            Primary::Play => play_label(language).to_owned(),
            Primary::PlayOffline => play_offline_label(language).to_owned(),
            // The helper starts the game after a successful update (`play_after`).
            Primary::Update => busy("Update and play", "Update und spielen"),
            Primary::Retry => busy("Retry update", "Erneut versuchen"),
            Primary::Restore => busy("Restore", "Wiederherstellen"),
            Primary::InstallRuntime => busy("Install game runtime", "Laufzeit installieren"),
            Primary::Busy => match &page.update {
                _ if page.game_running => running_label(language).to_owned(),
                _ if page.runtime.installing() => runtime_busy_label(&page.runtime, language),
                Update::Downloading {
                    received, total, ..
                } => {
                    let (_, percent) = download_fraction(*received, *total);
                    match (language, repair) {
                        (Language::English, false) => format!("Downloading · {percent}%"),
                        (Language::German, false) => format!("Wird geladen · {percent}%"),
                        (Language::English, true) => format!("Repairing · {percent}%"),
                        (Language::German, true) => format!("Reparatur · {percent}%"),
                    }
                }
                Update::Verifying(_) => busy("Verifying…", "Wird geprüft…"),
                Update::WaitingForPermission(_) => {
                    busy("Waiting for permission", "Warte auf Freigabe")
                }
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
        cancel: secondary == Secondary::Cancel,
    };
    if page.game_running {
        text.status = running_title(language).to_owned();
        return text;
    }
    let ready = || match page.network {
        Network::Checking => busy("Checking network…", "Netzwerk wird geprüft…"),
        Network::Online => busy("Ready to play", "Bereit zum Spielen"),
        Network::Unavailable => busy("Server unavailable", "Server nicht erreichbar"),
    };
    match &page.update {
        Update::Idle | Update::UpToDate => text.status = ready(),
        Update::Checking => {
            text.status = busy("Checking for updates…", "Suche nach Updates…");
        }
        Update::ServiceUnavailable => {
            text.status = if page.network == Network::Unavailable {
                ready()
            } else {
                busy(
                    "Update service unavailable",
                    "Update-Dienst nicht erreichbar",
                )
            };
        }
        Update::Available(offer) => {
            text.status = match language {
                Language::English => {
                    format!("Update available · {} MB", format_mb(offer.size, language))
                }
                Language::German => {
                    format!("Update verfügbar · {} MB", format_mb(offer.size, language))
                }
            };
            if page.runtime_needed() {
                text.note = update_includes_runtime_note(language);
            }
        }
        Update::Downloading {
            received, total, ..
        } => {
            let (fraction, _) = download_fraction(*received, *total);
            text.status = if *total == 0 {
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
            text.status = match language {
                Language::English => format!("Verifying update{version}"),
                Language::German => format!("Update{version} wird geprüft"),
            };
            text.progress = Some(1.0);
        }
        Update::WaitingForPermission(_) => {
            text.status = busy(
                "Confirm the Windows prompt",
                "Bestätige die Windows-Abfrage",
            );
            text.note = busy(
                "Administrator permission installs the update",
                "Die Administratorfreigabe installiert das Update",
            );
            text.note_tone = "tan";
            text.progress = Some(1.0);
        }
        Update::Applying(_) => {
            text.status = busy("Installing update", "Update wird installiert");
            text.note = busy(
                "The launcher restarts when it is done",
                "Der Launcher startet danach neu",
            );
            text.progress = Some(1.0);
        }
        Update::Failed {
            message,
            stage,
            restored,
            ..
        } => {
            text.status = match (stage, restored) {
                (FailureStage::Prepare, _) => busy(
                    "Update failed · nothing was changed",
                    "Update fehlgeschlagen · nichts geändert",
                ),
                (FailureStage::Install, true) => busy(
                    "Update failed · installation restored",
                    "Update fehlgeschlagen · wiederhergestellt",
                ),
                (FailureStage::Install, false) => busy("Update failed", "Update fehlgeschlagen"),
            };
            text.note = if message.is_empty() {
                busy(
                    "An interrupted update was undone. Try again.",
                    "Ein unterbrochenes Update wurde rückgängig gemacht. Versuche es erneut.",
                )
            } else {
                message.clone()
            };
            text.note_tone = "danger";
        }
        Update::RecoveryNeeded => {
            text.status = busy("An update was interrupted", "Ein Update wurde unterbrochen");
            text.note = busy(
                "Restore your installation before playing online",
                "Stelle deine Installation wieder her, bevor du online spielst",
            );
            text.note_tone = "tan";
        }
    }
    // The runtime replaces "Ready to play" (and shows its own progress) when the update part
    // has nothing more important to say.
    if matches!(
        page.update,
        Update::Idle | Update::UpToDate | Update::ServiceUnavailable
    ) {
        apply_runtime_home(page, language, &mut text);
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

// ---- Visual C++ runtime (new in the port) ----------------------------------------------------

/// The fraction of a runtime download, 0..=1, for the primary button's progress fill.
fn runtime_fraction(stage: RuntimeStage) -> f32 {
    match stage {
        RuntimeStage::Downloading { received, total } => {
            #[allow(clippy::cast_possible_truncation)]
            let fraction = download_fraction(received, total).0 as f32;
            fraction
        }
        _ => 1.0,
    }
}

/// The primary button label while the runtime installs.
fn runtime_busy_label(state: &RuntimeState, language: Language) -> String {
    let busy = |en: &str, de: &str| pick(language, en, de).to_owned();
    match state {
        RuntimeState::Installing {
            stage: RuntimeStage::Downloading { received, total },
            ..
        } => {
            let (_, percent) = download_fraction(*received, *total);
            match language {
                Language::English => format!("Downloading · {percent}%"),
                Language::German => format!("Wird geladen · {percent}%"),
            }
        }
        RuntimeState::Installing {
            stage: RuntimeStage::Verifying,
            ..
        } => busy("Verifying…", "Wird geprüft…"),
        RuntimeState::Installing {
            stage: RuntimeStage::WaitingForPermission,
            ..
        } => busy("Waiting for permission", "Warte auf Freigabe"),
        _ => busy("Installing…", "Wird installiert…"),
    }
}

/// The note under the play bar while an update that includes the runtime is offered.
fn update_includes_runtime_note(language: Language) -> String {
    pick(
        language,
        "Also installs the Microsoft Visual C++ runtime",
        "Installiert auch die Microsoft-Visual-C++-Laufzeit",
    )
    .to_owned()
}

/// The play bar status and note for the runtime states that replace "Ready to play": the
/// runtime is missing or outdated (offered, with the last failure when there was one), or its
/// installation is running.
fn apply_runtime_home(page: &MainPage, language: Language, text: &mut HomeText) {
    let busy = |en: &str, de: &str| pick(language, en, de).to_owned();
    match &page.runtime {
        RuntimeState::Needed { outdated, failure } => {
            text.status = if *outdated {
                busy("Game runtime outdated", "Spiel-Laufzeit veraltet")
            } else {
                busy("Game runtime missing", "Spiel-Laufzeit fehlt")
            };
            match failure {
                Some(message) => {
                    text.note.clone_from(message);
                    text.note_tone = "danger";
                }
                None => {
                    text.note = busy(
                        "Zero Hour needs the Microsoft Visual C++ runtime",
                        "Zero Hour benötigt die Microsoft-Visual-C++-Laufzeit",
                    );
                    text.note_tone = "tan";
                }
            }
        }
        RuntimeState::Installing { stage, .. } => {
            text.progress = Some(runtime_fraction(*stage));
            match stage {
                RuntimeStage::Downloading { received, total } => {
                    text.status = if *total == 0 {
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
                    text.note = busy(
                        "Downloading the game runtime",
                        "Spiel-Laufzeit wird geladen",
                    );
                }
                RuntimeStage::Verifying => {
                    text.status = busy("Verifying game runtime", "Spiel-Laufzeit wird geprüft");
                }
                RuntimeStage::WaitingForPermission => {
                    text.status = busy(
                        "Confirm the Windows prompt",
                        "Bestätige die Windows-Abfrage",
                    );
                    text.note = busy(
                        "Administrator permission installs the runtime",
                        "Die Administratorfreigabe installiert die Laufzeit",
                    );
                    text.note_tone = "tan";
                }
                RuntimeStage::Applying => {
                    text.status =
                        busy("Installing game runtime", "Spiel-Laufzeit wird installiert");
                    text.note = busy(
                        "The launcher restarts when it is done",
                        "Der Launcher startet danach neu",
                    );
                }
            }
        }
        RuntimeState::Unknown | RuntimeState::Ready => {}
    }
}

/// A short sentence for a runtime preparation error (download, verification, the helper start).
pub fn runtime_error_text(error: &UpdateError, language: Language) -> String {
    match error {
        UpdateError::Download(_) | UpdateError::ManifestUnavailable(_) => pick(
            language,
            "The game runtime could not be downloaded. Check your connection and try again.",
            "Die Spiel-Laufzeit konnte nicht geladen werden. Prüfe deine Verbindung und versuche es erneut.",
        )
        .to_owned(),
        UpdateError::Verification(_) => pick(
            language,
            "The game runtime download was damaged (size or checksum mismatch). Try again.",
            "Der Download der Spiel-Laufzeit war beschädigt (Größe oder Prüfsumme falsch). Versuche es erneut.",
        )
        .to_owned(),
        UpdateError::UacCancelled => pick(
            language,
            "Administrator permission was declined. The game runtime was not installed.",
            "Die Administratorfreigabe wurde abgelehnt. Die Spiel-Laufzeit wurde nicht installiert.",
        )
        .to_owned(),
        UpdateError::GameRunning => pick(
            language,
            "Close Zero Hour before installing the game runtime.",
            "Schließe Zero Hour, bevor du die Spiel-Laufzeit installierst.",
        )
        .to_owned(),
        UpdateError::Cancelled => pick(language, "Cancelled.", "Abgebrochen.").to_owned(),
        other => format!(
            "{}: {other}",
            pick(
                language,
                "The game runtime could not be installed",
                "Die Spiel-Laufzeit konnte nicht installiert werden"
            )
        ),
    }
}

/// The helper's report of a failed runtime setup (from `last-update-result.json`): the exit
/// code of the Microsoft installer, or why it never ran.
pub fn runtime_failure_text(report: &RuntimeReport, language: Language) -> String {
    // Short: the home shows it on one line of the play bar.
    match (&report.message, report.outcome) {
        (Some(detail), _) => format!(
            "{}: {detail}",
            pick(
                language,
                "Runtime setup failed",
                "Laufzeit-Setup fehlgeschlagen"
            )
        ),
        (None, RuntimeOutcome::Failed(code)) => match language {
            Language::English => format!("Runtime setup failed (exit code {code})"),
            Language::German => format!("Laufzeit-Setup fehlgeschlagen (Code {code})"),
        },
        (None, _) => String::new(),
    }
}

/// The Troubleshooting result line after the helper ran (shown after the relaunch). The flag is
/// true for an error.
pub fn runtime_result_line(report: &RuntimeReport, language: Language) -> (String, bool) {
    match report.outcome {
        RuntimeOutcome::Installed => (
            pick(
                language,
                "The Visual C++ runtime is up to date.",
                "Die Visual-C++-Laufzeit ist auf dem neuesten Stand.",
            )
            .to_owned(),
            false,
        ),
        RuntimeOutcome::RestartRequired => (
            pick(
                language,
                "Restart Windows to finish the Visual C++ runtime setup.",
                "Starte Windows neu, um die Einrichtung der Visual-C++-Laufzeit abzuschließen.",
            )
            .to_owned(),
            false,
        ),
        RuntimeOutcome::Cancelled => (
            pick(
                language,
                "Cancelled. The Visual C++ runtime was not installed.",
                "Abgebrochen. Die Visual-C++-Laufzeit wurde nicht installiert.",
            )
            .to_owned(),
            false,
        ),
        RuntimeOutcome::Failed(_) => (runtime_failure_text(report, language), true),
    }
}

/// A diagnostics row whose status label can carry a value: detail, label, tone.
pub type RuntimeRow = (String, String, &'static str);

/// Diagnostics "Visual C++ runtime (x86)" row; `None` while the check is still running.
/// `minimum` is the configured minimum version, shown for an outdated runtime.
pub fn runtime_row(
    status: Option<&RuntimeStatus>,
    minimum: &str,
    language: Language,
) -> RuntimeRow {
    let row = |detail: String, label: String, tone| (detail, label, tone);
    match status {
        None => row(
            pick(
                language,
                "Checking the registry…",
                "Registrierung wird geprüft…",
            )
            .to_owned(),
            pick(language, "Checking", "Wird geprüft").to_owned(),
            "tan",
        ),
        Some(RuntimeStatus::Present { version }) => row(
            pick(
                language,
                "Microsoft Visual C++ runtime for Zero Hour.",
                "Microsoft-Visual-C++-Laufzeit für Zero Hour.",
            )
            .to_owned(),
            // The pill carries the version: the row has room for one short value.
            match language {
                Language::English => format!("Installed {version}"),
                Language::German => format!("Installiert {version}"),
            },
            "green",
        ),
        Some(RuntimeStatus::Outdated { version }) => row(
            match language {
                Language::English => {
                    format!("Version {version} is older than the required {minimum}.")
                }
                Language::German => {
                    format!("Version {version} ist älter als die benötigte {minimum}.")
                }
            },
            pick(language, "Outdated", "Veraltet").to_owned(),
            "tan",
        ),
        Some(RuntimeStatus::Missing) => row(
            pick(
                language,
                "Zero Hour needs the Microsoft Visual C++ runtime (x86).",
                "Zero Hour benötigt die Microsoft-Visual-C++-Laufzeit (x86).",
            )
            .to_owned(),
            pick(language, "Missing", "Fehlt").to_owned(),
            "tan",
        ),
    }
}

/// The Install / Repair button label and whether it can be clicked: not while the state is
/// unknown or a change is running.
pub fn runtime_action(
    status: Option<&RuntimeStatus>,
    busy: bool,
    language: Language,
) -> (&'static str, bool) {
    if busy {
        return (pick(language, "Working…", "Wird ausgeführt…"), false);
    }
    match status {
        Some(RuntimeStatus::Present { .. }) => (pick(language, "Repair", "Reparieren"), true),
        Some(RuntimeStatus::Missing | RuntimeStatus::Outdated { .. }) => {
            (pick(language, "Install", "Installieren"), true)
        }
        None => (pick(language, "Install", "Installieren"), false),
    }
}

/// The Troubleshooting message when an action cannot start now.
pub fn runtime_unavailable_text(language: Language) -> &'static str {
    pick(
        language,
        "The runtime cannot be changed while the game runs or an update is being installed.",
        "Die Laufzeit kann nicht geändert werden, solange das Spiel läuft oder ein Update installiert wird.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_update_notice_in_both_languages() {
        use crate::selfupdate::Version;
        let v = Version([1, 0, 14, 0]);
        assert_eq!(launcher_update_notice(&Notice::None, Language::German), "");
        assert_eq!(
            launcher_update_notice(&Notice::Available(v), Language::English),
            "Launcher update 1.0.14 available · Restart to update"
        );
        assert_eq!(
            launcher_update_notice(&Notice::Available(v), Language::German),
            "Launcher-Update 1.0.14 verfügbar · Neu starten zum Aktualisieren"
        );
        let downloading = Notice::Downloading {
            version: v,
            percent: 42,
        };
        assert_eq!(
            launcher_update_notice(&downloading, Language::English),
            "Downloading launcher update 1.0.14 · 42%"
        );
        assert_eq!(
            launcher_update_notice(&downloading, Language::German),
            "Launcher-Update 1.0.14 wird geladen · 42 %"
        );
        for notice in [Notice::Verifying(v), Notice::Starting(v), Notice::Failed(v)] {
            let (en, de) = (
                launcher_update_notice(&notice, Language::English),
                launcher_update_notice(&notice, Language::German),
            );
            assert!(!en.is_empty() && !de.is_empty() && en != de, "{notice:?}");
        }
    }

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
        let missing = launch_error_text(
            &LaunchError::ExecutableMissing("a.exe".into()),
            Language::English,
        );
        assert!(missing.starts_with("a.exe was not found"));
        let invalid = launch_error_text(
            &LaunchError::InvalidClientExe("..\\x.exe".into()),
            Language::German,
        );
        assert!(invalid.contains("launcher.json"));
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
        assert_eq!(release_label(Some("240117")), "240117");
        assert_eq!(release_label(None), "—");
        assert_eq!(
            patch_fact(&PatchStatus::Recognized("1.0.1".into()), Language::English),
            "Patch 1.0.1"
        );
        assert_eq!(
            patch_fact(&PatchStatus::Missing, Language::German),
            "Patch: fehlt"
        );
        assert_eq!(
            patch_fact(&PatchStatus::VerificationUnavailable, Language::English),
            "Patch: could not verify"
        );
        assert_eq!(
            patch_pill(&PatchStatus::Unrecognized, Language::English).1,
            "danger"
        );
        // The repair recommendation replaces the fact and turns it into a warning.
        assert_eq!(
            patch_fact_view(&PatchStatus::Missing, true, Language::English),
            ("Patch missing \u{b7} repair recommended".to_owned(), true)
        );
        assert_eq!(
            patch_fact_view(&PatchStatus::Unrecognized, true, Language::German),
            ("Patch unbekannt \u{b7} Reparatur ratsam".to_owned(), true)
        );
        assert_eq!(
            patch_fact_view(&PatchStatus::Missing, false, Language::German),
            ("Patch: fehlt".to_owned(), false)
        );
        assert_eq!(exe_pill(None, Language::English).0, "Not installed");
        assert_eq!(
            exe_pill(Some("1"), Language::English),
            ("1".into(), "green")
        );
        assert_eq!(
            anticheat_fact("easyanticheat", true, Language::English),
            "Anti-cheat"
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
    }

    #[test]
    fn home_states_have_spec_copy() {
        assert_eq!(home_note(View::Checking, Language::English), "Checking…");
        assert_eq!(
            home_note(View::Unavailable, Language::German),
            "Online-Dienste nicht verfügbar"
        );
        assert_eq!(home_note(View::GameRunning, Language::English), "");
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
    fn update_states_have_their_play_bar_text() {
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
        assert_eq!(text.status, "Update verfügbar · 3,3 MB");
        assert_eq!(text.primary, "Update und spielen");
        assert_eq!(text.secondary, "Ohne Update spielen");
        assert!(!text.cancel);
        page.reduce(Event::UpdateRequested);
        page.reduce(Event::UpdateProgress(
            crate::updater::Progress::Downloading {
                received: 1024 * 1024,
                total: 4 * 1024 * 1024,
            },
        ));
        let text = home_text(&page, Language::English);
        assert_eq!(text.status, "1.0 of 4.0 MB");
        assert_eq!(text.progress, Some(0.25));
        assert_eq!(
            (text.primary.as_str(), text.primary_enabled),
            ("Downloading · 25%", false)
        );
        assert_eq!(text.secondary, "Cancel download");
        assert!(text.cancel && text.secondary_enabled);
        page.update = Update::UpToDate;
        let ready = home_text(&page, Language::English);
        assert_eq!(
            (ready.status.as_str(), ready.note.as_str()),
            ("Ready to play", "")
        );
        page.network = Network::Unavailable;
        let offline = home_text(&page, Language::English);
        assert_eq!(offline.primary, "Play offline");
        assert_eq!(offline.status, "Server unavailable");
        page.update = Update::Failed {
            offer: None,
            message: "Access denied.".into(),
            stage: FailureStage::Install,
            restored: true,
        };
        let failed = home_text(&page, Language::English);
        assert_eq!(failed.status, "Update failed · installation restored");
        assert_eq!(
            (failed.note.as_str(), failed.note_tone),
            ("Access denied.", "danger")
        );
        assert_eq!(failed.primary, "Retry update");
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

    // ---- Visual C++ runtime -----------------------------------------------------------------

    fn version() -> crate::vcruntime::RuntimeVersion {
        crate::vcruntime::RuntimeVersion::new(14, 51, 36247)
    }

    fn page_with(runtime: RuntimeState) -> MainPage {
        MainPage {
            network: Network::Online,
            update: Update::UpToDate,
            runtime,
            ..MainPage::default()
        }
    }

    #[test]
    fn the_troubleshooting_runtime_row_covers_every_status_in_both_languages() {
        let present = RuntimeStatus::Present { version: version() };
        let outdated = RuntimeStatus::Outdated {
            version: crate::vcruntime::RuntimeVersion::new(14, 30, 1),
        };
        for language in [Language::English, Language::German] {
            for (status, tone) in [
                (None, "tan"),
                (Some(present), "green"),
                (Some(outdated), "tan"),
                (Some(RuntimeStatus::Missing), "tan"),
            ] {
                let (detail, label, row_tone) =
                    runtime_row(status.as_ref(), "14.51.36247", language);
                assert!(!detail.is_empty() && !label.is_empty());
                assert_eq!(row_tone, tone, "{status:?}");
            }
        }
        assert_eq!(
            runtime_row(Some(&present), "14.51.36247", Language::English).1,
            "Installed 14.51.36247"
        );
        assert_eq!(
            runtime_row(Some(&present), "14.51.36247", Language::German).1,
            "Installiert 14.51.36247"
        );
        assert_eq!(
            runtime_row(Some(&RuntimeStatus::Missing), "x", Language::English).1,
            "Missing"
        );
        assert_eq!(
            runtime_row(Some(&RuntimeStatus::Missing), "x", Language::German).1,
            "Fehlt"
        );
        let (detail, label, _) = runtime_row(Some(&outdated), "14.51.36247", Language::English);
        assert_eq!(label, "Outdated");
        assert_eq!(
            detail,
            "Version 14.30.1 is older than the required 14.51.36247."
        );
        assert_eq!(
            runtime_row(Some(&outdated), "14.51.36247", Language::German).1,
            "Veraltet"
        );
    }

    #[test]
    fn the_troubleshooting_runtime_action_installs_repairs_and_waits() {
        let present = RuntimeStatus::Present { version: version() };
        assert_eq!(
            runtime_action(Some(&present), false, Language::English),
            ("Repair", true)
        );
        assert_eq!(
            runtime_action(Some(&RuntimeStatus::Missing), false, Language::German),
            ("Installieren", true)
        );
        assert_eq!(
            runtime_action(
                Some(&RuntimeStatus::Outdated { version: version() }),
                false,
                Language::English
            ),
            ("Install", true)
        );
        assert!(!runtime_action(None, false, Language::English).1);
        assert!(!runtime_action(Some(&present), true, Language::English).1);
    }

    #[test]
    fn the_home_offers_the_runtime_with_a_short_reason() {
        let missing = page_with(RuntimeState::Needed {
            outdated: false,
            failure: None,
        });
        let en = home_text(&missing, Language::English);
        assert_eq!(en.primary, "Install game runtime");
        assert!(en.primary_enabled);
        assert_eq!(en.status, "Game runtime missing");
        assert_eq!(en.note, "Zero Hour needs the Microsoft Visual C++ runtime");
        assert_eq!(en.note_tone, "tan");
        assert_eq!(en.secondary, "Play anyway");
        let de = home_text(&missing, Language::German);
        assert_eq!(de.primary, "Laufzeit installieren");
        assert_eq!(de.status, "Spiel-Laufzeit fehlt");
        assert_eq!(de.secondary, "Trotzdem spielen");
        assert!(de.note.starts_with("Zero Hour benötigt"));
        let outdated = page_with(RuntimeState::Needed {
            outdated: true,
            failure: None,
        });
        assert_eq!(
            home_text(&outdated, Language::English).status,
            "Game runtime outdated"
        );
        // A present runtime changes nothing.
        let ready = home_text(&page_with(RuntimeState::Ready), Language::English);
        assert_eq!(ready.primary, "Play");
        assert_eq!(ready.status, "Ready to play");
        assert!(ready.note.is_empty());
    }

    #[test]
    fn a_failed_attempt_is_shown_in_the_danger_tone_and_offered_again() {
        let failed = page_with(RuntimeState::Needed {
            outdated: false,
            failure: Some("Runtime setup failed (exit code 1603)".into()),
        });
        let text = home_text(&failed, Language::English);
        assert_eq!(text.note, "Runtime setup failed (exit code 1603)");
        assert_eq!(text.note_tone, "danger");
        assert_eq!(text.primary, "Install game runtime");
    }

    #[test]
    fn an_update_that_includes_the_runtime_says_so() {
        let mut page = page_with(RuntimeState::Needed {
            outdated: false,
            failure: None,
        });
        page.update = Update::Available(Offer {
            version: "240117".into(),
            size: 100,
            repair: false,
        });
        let en = home_text(&page, Language::English);
        assert_eq!(en.primary, "Update and play");
        assert_eq!(en.note, "Also installs the Microsoft Visual C++ runtime");
        assert_eq!(en.note_tone, "muted");
        assert!(
            home_text(&page, Language::German)
                .note
                .starts_with("Installiert auch")
        );
        // Without the runtime need the update shows no note.
        page.runtime = RuntimeState::Ready;
        assert!(home_text(&page, Language::English).note.is_empty());
    }

    #[test]
    fn the_runtime_installation_shows_its_stages() {
        let installing = |stage| {
            page_with(RuntimeState::Installing {
                stage,
                action: crate::vcruntime::RuntimeAction::Install,
                outdated: false,
            })
        };
        let download = home_text(
            &installing(RuntimeStage::Downloading {
                received: 3 * 1024 * 1024,
                total: 6 * 1024 * 1024,
            }),
            Language::English,
        );
        assert_eq!(download.primary, "Downloading · 50%");
        assert_eq!(download.status, "3.0 of 6.0 MB");
        assert!(!download.primary_enabled);
        assert!(download.cancel);
        assert_eq!(download.secondary, "Cancel download");
        let permission = home_text(
            &installing(RuntimeStage::WaitingForPermission),
            Language::German,
        );
        assert_eq!(permission.primary, "Warte auf Freigabe");
        assert_eq!(permission.status, "Bestätige die Windows-Abfrage");
        assert!(permission.note.contains("Laufzeit"));
        let applying = home_text(&installing(RuntimeStage::Applying), Language::English);
        assert_eq!(applying.status, "Installing game runtime");
        assert_eq!(applying.primary, "Installing…");
        assert!(!applying.cancel);
        assert_eq!(applying.progress, Some(1.0));
    }

    #[test]
    fn runtime_errors_and_reports_are_readable() {
        use crate::vcruntime::RuntimeReport;
        assert!(
            runtime_error_text(&UpdateError::Download("x".into()), Language::English)
                .contains("downloaded")
        );
        assert!(
            runtime_error_text(&UpdateError::Verification("x".into()), Language::German)
                .contains("beschädigt")
        );
        assert!(
            runtime_error_text(&UpdateError::UacCancelled, Language::English).contains("declined")
        );
        let failed = RuntimeReport::from_outcome(RuntimeOutcome::Failed(1603));
        assert_eq!(
            runtime_failure_text(&failed, Language::English),
            "Runtime setup failed (exit code 1603)"
        );
        assert!(runtime_failure_text(&failed, Language::German).contains("Code 1603"));
        let refused = RuntimeReport::not_run("hash mismatch");
        assert!(runtime_failure_text(&refused, Language::English).ends_with("hash mismatch"));
        let (line, error) = runtime_result_line(&failed, Language::English);
        assert!(error && line.contains("1603"));
        for (outcome, is_error) in [
            (RuntimeOutcome::Installed, false),
            (RuntimeOutcome::RestartRequired, false),
            (RuntimeOutcome::Cancelled, false),
        ] {
            for language in [Language::English, Language::German] {
                let (line, error) =
                    runtime_result_line(&RuntimeReport::from_outcome(outcome), language);
                assert!(!line.is_empty());
                assert_eq!(error, is_error);
            }
        }
        assert!(
            runtime_result_line(
                &RuntimeReport::from_outcome(RuntimeOutcome::RestartRequired),
                Language::English
            )
            .0
            .contains("Restart Windows")
        );
    }
}
