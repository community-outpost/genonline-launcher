//! Localised (English and German) strings of Options > Troubleshooting and Content & plugins
//! that depend on runtime values: Control Bar Pro states and errors, integrity and map cache
//! summaries, repair results. The diagnostics rows themselves are in `diagnostics::view`.

use crate::{
    app_state::Language,
    controlbar::{ControlBarError, Preset, State as ControlBarState},
    integrity::IntegrityResult,
    mapcache::{MapCacheInspection, MapCacheRepairResult},
    settings::options::{ApplyError, Page},
    version::PatchStatus,
};

fn pick<'a>(language: Language, en: &'a str, de: &'a str) -> &'a str {
    if language == Language::German { de } else { en }
}

/// The "latest release" lookup of the Community Patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Latest {
    Checking,
    Known(String),
    Unavailable,
}

pub fn latest_text(latest: &Latest, language: Language) -> String {
    match latest {
        Latest::Checking => {
            pick(language, "Checking\u{2026}", "Wird gepr\u{fc}ft\u{2026}").to_owned()
        }
        Latest::Known(version) => version.clone(),
        Latest::Unavailable => pick(language, "Unavailable", "Nicht verf\u{fc}gbar").to_owned(),
    }
}

/// `RepairDescription` of the patch status, English (it feeds the integrity summary).
pub fn patch_issue(status: &PatchStatus, language: Language) -> Option<String> {
    match status {
        PatchStatus::Missing => Some(
            pick(
                language,
                "Community Data Patch is missing",
                "Community-Daten-Patch fehlt",
            )
            .to_owned(),
        ),
        PatchStatus::Unrecognized => Some(
            pick(
                language,
                "Community Data Patch does not match any published release",
                "Community-Daten-Patch entspricht keiner ver\u{f6}ffentlichten Version",
            )
            .to_owned(),
        ),
        _ => None,
    }
}

/// The "Installed version" pill of Content & plugins (`PopulateCommunityPatchDetailsAsync`):
/// the version when recognised, else the C# wording ("Missing - repair required",
/// "Unrecognized - repair required"), shortened to fit the pill where C# has a long sentence
/// ("Present - release verification unavailable"). `None` while checking.
pub fn patch_installed(status: Option<&PatchStatus>, language: Language) -> (String, &'static str) {
    match status {
        None => (
            pick(language, "Checking", "Wird gepr\u{fc}ft").to_owned(),
            "muted",
        ),
        Some(PatchStatus::Recognized(version)) => (version.clone(), "green"),
        Some(PatchStatus::Missing) => (
            pick(language, "Missing - repair required", "Fehlt - reparieren").to_owned(),
            "tan",
        ),
        Some(PatchStatus::Unrecognized) => (
            pick(
                language,
                "Unrecognized - repair required",
                "Unbekannt - reparieren",
            )
            .to_owned(),
            "danger",
        ),
        Some(PatchStatus::VerificationUnavailable) => (
            pick(
                language,
                "Present - not verified",
                "Vorhanden - nicht gepr\u{fc}ft",
            )
            .to_owned(),
            "tan",
        ),
    }
}

/// The repair recommendation of the patch plate (the `RepairNoticeBar` message): the patch issue,
/// only while a repair is recommended (`repair_recommended` already includes "the patch is turned
/// on").
pub fn patch_repair_notice(
    status: Option<&PatchStatus>,
    repair_recommended: bool,
    language: Language,
) -> Option<String> {
    if !repair_recommended {
        return None;
    }
    let issue = patch_issue(status?, language)?;
    Some(match language {
        Language::English => format!("Repair recommended: {issue}."),
        Language::German => format!("Reparatur empfohlen: {issue}."),
    })
}

/// What the Control Bar Pro plate shows and enables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlBarView {
    pub status: String,
    pub tone: &'static str,
    pub detail: String,
    pub install_text: String,
    pub install_enabled: bool,
    pub uninstall_enabled: bool,
}

/// `state` is `None` until the first inspection ran. `recommended` is the preset for the game
/// resolution, `game_found` whether `W3DZH.big` exists.
pub fn control_bar_view(
    state: Option<&ControlBarState>,
    recommended: &Preset,
    game_found: bool,
    game_running: bool,
    language: Language,
) -> ControlBarView {
    let name = recommended.display_name;
    let Some(state) = state else {
        return ControlBarView {
            status: pick(language, "Checking", "Wird gepr\u{fc}ft").to_owned(),
            tone: "muted",
            detail: String::new(),
            install_text: pick(language, "Install", "Installieren").to_owned(),
            install_enabled: false,
            uninstall_enabled: false,
        };
    };
    let mut view = if state.externally_managed() {
        ControlBarView {
            status: pick(language, "Managed elsewhere", "Extern verwaltet").to_owned(),
            tone: "tan",
            detail: pick(
                language,
                "Installed outside the launcher. Use its original installer to change or remove it.",
                "Au\u{df}erhalb des Launchers installiert. \u{c4}ndere oder entferne es mit dem urspr\u{fc}nglichen Installationsprogramm.",
            )
            .to_owned(),
            install_text: pick(language, "Install", "Installieren").to_owned(),
            install_enabled: false,
            uninstall_enabled: false,
        }
    } else if state.installed {
        let active = state
            .preset_id
            .and_then(crate::controlbar::find_preset)
            .unwrap_or(recommended);
        let same = active.id == recommended.id;
        ControlBarView {
            status: pick(language, "Installed", "Installiert").to_owned(),
            tone: "green",
            detail: if same {
                match language {
                    Language::English => format!(
                        "Using {}. The closest preset is chosen automatically.",
                        active.display_name
                    ),
                    Language::German => format!(
                        "Verwendet {}. Das passendste Paket wird automatisch gew\u{e4}hlt.",
                        active.display_name
                    ),
                }
            } else {
                match language {
                    Language::English => format!(
                        "Installed for {}. The game resolution matches {name}.",
                        active.display_name
                    ),
                    Language::German => format!(
                        "Installiert f\u{fc}r {}. Die Spielaufl\u{f6}sung passt zu {name}.",
                        active.display_name
                    ),
                }
            },
            install_text: if same {
                pick(language, "Reinstall", "Neu installieren").to_owned()
            } else {
                match language {
                    Language::English => format!("Switch to {name}"),
                    Language::German => format!("Auf {name} wechseln"),
                }
            },
            install_enabled: true,
            uninstall_enabled: true,
        }
    } else if state.partial {
        ControlBarView {
            status: pick(language, "Incomplete", "Unvollst\u{e4}ndig").to_owned(),
            tone: "tan",
            detail: pick(
                language,
                "Incomplete installation detected. Reinstalling replaces the launcher's files.",
                "Unvollst\u{e4}ndige Installation erkannt. Neu installieren ersetzt die Dateien des Launchers.",
            )
            .to_owned(),
            install_text: pick(language, "Repair", "Reparieren").to_owned(),
            install_enabled: true,
            uninstall_enabled: true,
        }
    } else {
        ControlBarView {
            status: pick(language, "Not installed", "Nicht installiert").to_owned(),
            tone: "muted",
            detail: match language {
                Language::English => format!("Will use {name}, based on the game resolution."),
                Language::German => format!("Verwendet {name}, passend zur Spielaufl\u{f6}sung."),
            },
            install_text: pick(language, "Install", "Installieren").to_owned(),
            install_enabled: true,
            uninstall_enabled: false,
        }
    };
    if !game_found {
        view.detail = pick(
            language,
            "The Zero Hour files could not be found in the game folder.",
            "Die Zero-Hour-Dateien wurden im Spielordner nicht gefunden.",
        )
        .to_owned();
        view.install_enabled = false;
    }
    if game_running {
        view.detail = pick(
            language,
            "Close Zero Hour before changing Control Bar Pro.",
            "Schlie\u{df}e Zero Hour, bevor du Control Bar Pro \u{e4}nderst.",
        )
        .to_owned();
        view.install_enabled = false;
        view.uninstall_enabled = false;
    }
    view
}

pub fn control_bar_error_text(error: &ControlBarError, language: Language) -> String {
    match error {
        ControlBarError::NotOwned => pick(
            language,
            "An existing Control Bar Pro installation was found. The launcher will not overwrite files it does not manage.",
            "Es gibt bereits eine Control-Bar-Pro-Installation. Der Launcher \u{fc}berschreibt keine Dateien, die er nicht verwaltet.",
        )
        .to_owned(),
        ControlBarError::InstallationNotFound => pick(
            language,
            "The Zero Hour installation could not be found.",
            "Die Zero-Hour-Installation wurde nicht gefunden.",
        )
        .to_owned(),
        ControlBarError::UnknownPreset => pick(
            language,
            "Unknown Control Bar Pro package.",
            "Unbekanntes Control-Bar-Pro-Paket.",
        )
        .to_owned(),
        ControlBarError::Download(detail) => match language {
            Language::English => format!("The package could not be downloaded: {detail}"),
            Language::German => format!("Das Paket konnte nicht heruntergeladen werden: {detail}"),
        },
        ControlBarError::InvalidArchive(detail) => match language {
            Language::English => format!("The package is not usable: {detail}"),
            Language::German => format!("Das Paket ist nicht verwendbar: {detail}"),
        },
        ControlBarError::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied => pick(
            language,
            "Windows refused to write to the game folder. Nothing was changed. Move the game out of a protected folder or run the launcher as administrator.",
            "Windows verweigert das Schreiben in den Spielordner. Es wurde nichts ge\u{e4}ndert. Verschiebe das Spiel aus einem gesch\u{fc}tzten Ordner oder starte den Launcher als Administrator.",
        )
        .to_owned(),
        ControlBarError::Io(io) => match language {
            Language::English => format!("The files could not be changed and were restored: {io}"),
            Language::German => format!("Die Dateien konnten nicht ge\u{e4}ndert werden und wurden wiederhergestellt: {io}"),
        },
    }
}

pub fn control_bar_installed_text(preset: &Preset, language: Language) -> String {
    match language {
        Language::English => format!("Control Bar Pro installed for {}.", preset.display_name),
        Language::German => format!(
            "Control Bar Pro f\u{fc}r {} installiert.",
            preset.display_name
        ),
    }
}

pub fn control_bar_removed_text(removed: usize, language: Language) -> String {
    match language {
        Language::English => format!("Control Bar Pro removed ({removed} files)."),
        Language::German => format!("Control Bar Pro entfernt ({removed} Dateien)."),
    }
}

pub fn control_bar_busy_text(installing: bool, language: Language) -> &'static str {
    match (installing, language) {
        (true, Language::English) => "Downloading and installing\u{2026}",
        (true, Language::German) => "Wird heruntergeladen und installiert\u{2026}",
        (false, Language::English) => "Removing\u{2026}",
        (false, Language::German) => "Wird entfernt\u{2026}",
    }
}

/// Status pill for the managed maps.
pub fn maps_pill(integrity: &IntegrityResult, language: Language) -> (String, &'static str) {
    let missing = integrity.missing_managed_map_files;
    if missing > 0 {
        let text = match language {
            Language::English => format!("{missing} missing"),
            Language::German => format!("{missing} fehlen"),
        };
        (text, "tan")
    } else if integrity.tracked_map_files == 0 {
        (
            pick(language, "None tracked", "Keine erfasst").to_owned(),
            "muted",
        )
    } else {
        (
            pick(language, "All present", "Vollst\u{e4}ndig").to_owned(),
            "green",
        )
    }
}

/// Status pill for `MapCache.ini`.
pub fn map_cache_pill(
    inspection: &MapCacheInspection,
    language: Language,
) -> (String, &'static str) {
    if !inspection.exists {
        (pick(language, "Missing", "Fehlt").to_owned(), "tan")
    } else if inspection.is_malformed {
        (
            pick(language, "Malformed", "Fehlerhaft").to_owned(),
            "danger",
        )
    } else if inspection.missing_initial_camera_positions > 0 {
        (
            pick(language, "Incomplete", "Unvollst\u{e4}ndig").to_owned(),
            "tan",
        )
    } else {
        (pick(language, "Healthy", "In Ordnung").to_owned(), "green")
    }
}

/// The sentence below the integrity pills: the repair recommendation when there is one,
/// otherwise the map counts.
pub fn integrity_summary(
    integrity: &IntegrityResult,
    patch_status: Option<&PatchStatus>,
    language: Language,
) -> String {
    let mut issues: Vec<String> = Vec::new();
    let missing = integrity.missing_managed_map_files;
    if missing > 0 {
        issues.push(match (language, missing) {
            (Language::English, 1) => "1 managed map file is missing".to_owned(),
            (Language::English, n) => format!("{n} managed map files are missing"),
            (Language::German, 1) => "1 verwaltete Kartendatei fehlt".to_owned(),
            (Language::German, n) => format!("{n} verwaltete Kartendateien fehlen"),
        });
    }
    if let Some(issue) = patch_status.and_then(|s| patch_issue(s, language)) {
        issues.push(issue);
    }
    if !issues.is_empty() {
        let list = issues.join(". ");
        return match language {
            Language::English => format!("Repair recommended: {list}."),
            Language::German => format!("Reparatur empfohlen: {list}."),
        };
    }
    match (language, integrity.tracked_map_files) {
        (Language::English, 0) => "No managed maps are tracked yet.".to_owned(),
        (Language::English, n) => format!("{n} managed map files are tracked and present."),
        (Language::German, 0) => "Noch keine verwalteten Karten erfasst.".to_owned(),
        (Language::German, n) => {
            format!("{n} verwaltete Kartendateien sind erfasst und vorhanden.")
        }
    }
}

pub fn diagnostics_ready(language: Language) -> &'static str {
    pick(language, "Ready to check", "Bereit zur Pr\u{fc}fung")
}

pub fn diagnostics_running(language: Language) -> &'static str {
    pick(
        language,
        "Running checks\u{2026}",
        "Pr\u{fc}fung l\u{e4}uft\u{2026}",
    )
}

pub fn diagnostics_cancelled(language: Language) -> &'static str {
    pick(language, "Diagnostics cancelled.", "Diagnose abgebrochen.")
}

pub fn diagnostics_failed(language: Language) -> &'static str {
    pick(
        language,
        "Diagnostics could not finish. Try again or ask for support.",
        "Die Diagnose konnte nicht abgeschlossen werden. Versuche es erneut oder frage den Support.",
    )
}

/// A settings page name as the tabs and the changed-pages list show it.
pub fn page_title(page: Page, language: Language) -> &'static str {
    match page {
        Page::Gameplay => "Gameplay",
        Page::Display => pick(language, "Display", "Anzeige"),
        Page::Audio => "Audio",
        Page::Social => "Social",
    }
}

/// `Gameplay, Display`: the pages with unapplied changes.
pub fn changed_pages_text(pages: &[Page], language: Language) -> String {
    pages
        .iter()
        .map(|&page| page_title(page, language))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn settings_saved(language: Language) -> &'static str {
    pick(language, "Settings saved", "Einstellungen gespeichert")
}

pub fn settings_save_failed(error: &ApplyError, language: Language) -> String {
    match language {
        Language::English => format!("The settings could not be saved. {error}"),
        Language::German => format!("Die Einstellungen konnten nicht gespeichert werden. {error}"),
    }
}

/// Why Apply is off: the game rewrites these files when it closes.
pub fn settings_game_running(language: Language) -> &'static str {
    pick(
        language,
        "The game is running. Close it to apply changes: it rewrites these files when it exits.",
        "Das Spiel l\u{e4}uft. Schlie\u{df}e es, um \u{c4}nderungen zu \u{fc}bernehmen: Es schreibt diese Dateien beim Beenden neu.",
    )
}

/// `settings.json could not be read`: defaults are staged and Apply replaces the file.
pub fn settings_unreadable(language: Language) -> &'static str {
    pick(
        language,
        "settings.json could not be read. Defaults are staged: Apply replaces the file, Discard leaves it as it is.",
        "settings.json konnte nicht gelesen werden. Standardwerte sind vorgemerkt: \u{dc}bernehmen ersetzt die Datei, Verwerfen l\u{e4}sst sie unver\u{e4}ndert.",
    )
}

pub fn game_running_notice(language: Language) -> &'static str {
    pick(
        language,
        "Close the game before repairing the map cache.",
        "Schlie\u{df}e das Spiel, bevor du den Kartencache reparierst.",
    )
}

/// Text and error flag for the line below "Repair map cache".
pub fn repair_result_text(result: &MapCacheRepairResult, language: Language) -> (String, bool) {
    if !result.errors.is_empty() {
        let detail = result.errors.join("; ");
        return (
            match language {
                Language::English => format!("The map cache could not be repaired: {detail}"),
                Language::German => {
                    format!("Der Kartencache konnte nicht repariert werden: {detail}")
                }
            },
            true,
        );
    }
    if result.caches_examined == 0 {
        return (
            pick(
                language,
                "The Zero Hour Documents folder does not exist yet.",
                "Der Zero-Hour-Dokumentenordner existiert noch nicht.",
            )
            .to_owned(),
            false,
        );
    }
    if result.caches_changed == 0 {
        return (
            pick(
                language,
                "The map cache is healthy. Nothing to repair.",
                "Der Kartencache ist in Ordnung. Nichts zu reparieren.",
            )
            .to_owned(),
            false,
        );
    }
    if result.caches_rebuilt > 0 {
        return (
            pick(
                language,
                "The map cache was reset. The game rebuilds it on the next start.",
                "Der Kartencache wurde zur\u{fc}ckgesetzt. Das Spiel baut ihn beim n\u{e4}chsten Start neu auf.",
            )
            .to_owned(),
            false,
        );
    }
    let n = result.camera_positions_added;
    (
        match (language, n) {
            (Language::English, 1) => "Repaired 1 incomplete map entry.".to_owned(),
            (Language::English, n) => format!("Repaired {n} incomplete map entries."),
            (Language::German, 1) => "1 unvollst\u{e4}ndiger Karteneintrag repariert.".to_owned(),
            (Language::German, n) => {
                format!("{n} unvollst\u{e4}ndige Karteneintr\u{e4}ge repariert.")
            }
        },
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{controlbar::PRESETS, mapcache};

    const EN: Language = Language::English;
    const DE: Language = Language::German;

    fn state(
        installed: bool,
        partial: bool,
        preset: Option<&'static str>,
        managed: bool,
    ) -> ControlBarState {
        ControlBarState {
            installed,
            partial,
            preset_id: preset,
            managed_by_launcher: managed,
        }
    }

    #[test]
    fn control_bar_states() {
        let hd = &PRESETS[2];
        let view = |s: Option<ControlBarState>, found, running| {
            control_bar_view(s.as_ref(), hd, found, running, EN)
        };
        let none = view(Some(state(false, false, None, false)), true, false);
        assert_eq!(
            (none.status.as_str(), none.tone),
            ("Not installed", "muted")
        );
        assert!(none.install_enabled && !none.uninstall_enabled);
        assert_eq!(
            none.detail,
            "Will use 1920 x 1080, based on the game resolution."
        );

        let same = view(
            Some(state(true, false, Some("1920x1080"), true)),
            true,
            false,
        );
        assert_eq!((same.status.as_str(), same.tone), ("Installed", "green"));
        assert_eq!(same.install_text, "Reinstall");
        assert!(same.install_enabled && same.uninstall_enabled);

        let other = view(
            Some(state(true, false, Some("1280x720"), true)),
            true,
            false,
        );
        assert_eq!(other.install_text, "Switch to 1920 x 1080");
        assert!(other.detail.starts_with("Installed for 1280 x 720"));

        let external = view(
            Some(state(true, false, Some("1280x720"), false)),
            true,
            false,
        );
        assert_eq!(external.status, "Managed elsewhere");
        assert!(!external.install_enabled && !external.uninstall_enabled);

        let partial = view(Some(state(false, true, None, true)), true, false);
        assert_eq!(partial.install_text, "Repair");
        assert!(partial.uninstall_enabled);

        let running = view(
            Some(state(true, false, Some("1920x1080"), true)),
            true,
            true,
        );
        assert!(!running.install_enabled && !running.uninstall_enabled);
        assert_eq!(
            running.detail,
            "Close Zero Hour before changing Control Bar Pro."
        );

        let missing = view(Some(state(false, false, None, false)), false, false);
        assert!(!missing.install_enabled);

        let checking = view(None, true, false);
        assert!(!checking.install_enabled && !checking.uninstall_enabled);
        let german = control_bar_view(Some(&state(false, false, None, false)), hd, true, false, DE);
        assert_eq!(german.status, "Nicht installiert");
    }

    #[test]
    fn errors_are_localised_and_permission_errors_are_explained() {
        let denied =
            ControlBarError::Io(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(control_bar_error_text(&denied, EN).contains("Nothing was changed"));
        assert!(control_bar_error_text(&denied, DE).contains("Administrator"));
        let other = ControlBarError::Io(std::io::Error::other("disk full"));
        assert!(control_bar_error_text(&other, EN).contains("disk full"));
        assert!(control_bar_error_text(&ControlBarError::NotOwned, DE).contains("verwaltet"));
        assert!(
            control_bar_error_text(&ControlBarError::Download("404".into()), EN).contains("404")
        );
    }

    fn inspection(content: Option<&str>) -> MapCacheInspection {
        let dir = tempfile::tempdir().unwrap();
        let path = mapcache::cache_path(dir.path());
        if let Some(content) = content {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
        }
        mapcache::inspect("Zero Hour", &path)
    }

    #[test]
    fn integrity_pills_and_summary() {
        let map_cache = |c| inspection(c);
        assert_eq!(
            map_cache_pill(&map_cache(None), EN),
            ("Missing".to_owned(), "tan")
        );
        assert_eq!(
            map_cache_pill(&map_cache(Some("junk\n")), EN),
            ("Malformed".to_owned(), "danger")
        );
        assert_eq!(
            map_cache_pill(&map_cache(Some("MapCache a\nEND\n")), EN),
            ("Incomplete".to_owned(), "tan")
        );
        assert_eq!(
            map_cache_pill(&map_cache(Some("; ok\n")), DE),
            ("In Ordnung".to_owned(), "green")
        );

        let mut integrity = IntegrityResult {
            missing_managed_map_files: 0,
            tracked_map_files: 0,
            zero_hour_map_cache: map_cache(Some("; ok\n")),
            community_patch_issue: None,
        };
        assert_eq!(
            maps_pill(&integrity, EN),
            ("None tracked".to_owned(), "muted")
        );
        assert_eq!(
            integrity_summary(&integrity, None, EN),
            "No managed maps are tracked yet."
        );
        integrity.tracked_map_files = 12;
        assert_eq!(
            maps_pill(&integrity, EN),
            ("All present".to_owned(), "green")
        );
        assert_eq!(
            integrity_summary(&integrity, None, EN),
            "12 managed map files are tracked and present."
        );
        integrity.missing_managed_map_files = 2;
        assert_eq!(maps_pill(&integrity, DE), ("2 fehlen".to_owned(), "tan"));
        assert_eq!(
            integrity_summary(&integrity, Some(&PatchStatus::Missing), EN),
            "Repair recommended: 2 managed map files are missing. Community Data Patch is missing."
        );
        assert!(
            integrity_summary(&integrity, None, DE)
                .starts_with("Reparatur empfohlen: 2 verwaltete")
        );
        // An unverifiable patch is not an issue.
        integrity.missing_managed_map_files = 0;
        assert!(
            !integrity_summary(&integrity, Some(&PatchStatus::VerificationUnavailable), EN)
                .contains("Repair")
        );
    }

    #[test]
    fn the_patch_plate_uses_the_csharp_texts_and_recommends_a_repair() {
        assert_eq!(patch_installed(None, EN), ("Checking".to_owned(), "muted"));
        assert_eq!(
            patch_installed(Some(&PatchStatus::Recognized("v1.0.1".into())), EN),
            ("v1.0.1".to_owned(), "green")
        );
        assert_eq!(
            patch_installed(Some(&PatchStatus::Missing), EN),
            ("Missing - repair required".to_owned(), "tan")
        );
        assert_eq!(
            patch_installed(Some(&PatchStatus::Unrecognized), EN),
            ("Unrecognized - repair required".to_owned(), "danger")
        );
        assert_eq!(
            patch_installed(Some(&PatchStatus::VerificationUnavailable), EN).0,
            "Present - not verified"
        );
        assert_eq!(
            patch_installed(Some(&PatchStatus::Missing), DE).0,
            "Fehlt - reparieren"
        );

        assert_eq!(
            patch_repair_notice(Some(&PatchStatus::Missing), true, EN).unwrap(),
            "Repair recommended: Community Data Patch is missing."
        );
        assert!(
            patch_repair_notice(Some(&PatchStatus::Unrecognized), true, DE)
                .unwrap()
                .starts_with("Reparatur empfohlen: Community-Daten-Patch entspricht keiner")
        );
        // Not recommended (disabled patch, or a status without a repair): no notice.
        assert_eq!(
            patch_repair_notice(Some(&PatchStatus::Missing), false, EN),
            None
        );
        assert_eq!(
            patch_repair_notice(Some(&PatchStatus::VerificationUnavailable), true, EN),
            None
        );
        assert_eq!(patch_repair_notice(None, true, EN), None);
    }

    #[test]
    fn repair_results() {
        let result = |examined, changed, added, rebuilt, errors: &[&str]| MapCacheRepairResult {
            caches_examined: examined,
            caches_changed: changed,
            camera_positions_added: added,
            caches_rebuilt: rebuilt,
            errors: errors.iter().map(|e| (*e).to_owned()).collect(),
        };
        assert_eq!(
            repair_result_text(&result(1, 0, 0, 0, &[]), EN),
            (
                "The map cache is healthy. Nothing to repair.".to_owned(),
                false
            )
        );
        assert!(!repair_result_text(&result(0, 0, 0, 0, &[]), EN).1);
        assert!(
            repair_result_text(&result(1, 1, 0, 1, &[]), EN)
                .0
                .contains("reset")
        );
        assert_eq!(
            repair_result_text(&result(1, 1, 3, 0, &[]), EN).0,
            "Repaired 3 incomplete map entries."
        );
        assert_eq!(
            repair_result_text(&result(1, 1, 1, 0, &[]), DE).0,
            "1 unvollst\u{e4}ndiger Karteneintrag repariert."
        );
        let failed = repair_result_text(&result(1, 0, 0, 0, &["Zero Hour: denied"]), EN);
        assert!(failed.1 && failed.0.contains("denied"));
    }

    #[test]
    fn settings_page_texts() {
        assert_eq!(page_title(Page::Display, EN), "Display");
        assert_eq!(page_title(Page::Display, DE), "Anzeige");
        assert_eq!(
            changed_pages_text(&[Page::Gameplay, Page::Audio], DE),
            "Gameplay, Audio"
        );
        assert_eq!(changed_pages_text(&[], EN), "");
        assert_eq!(settings_saved(EN), "Settings saved");
        assert!(settings_game_running(EN).contains("game is running"));
        assert!(settings_unreadable(DE).contains("settings.json"));
        let error = ApplyError::Ini(std::io::Error::other("denied"));
        assert!(settings_save_failed(&error, EN).contains("Options.ini: denied"));
        assert!(settings_save_failed(&error, DE).starts_with("Die Einstellungen"));
    }

    #[test]
    fn small_texts() {
        assert_eq!(latest_text(&Latest::Known("v1".into()), EN), "v1");
        assert_eq!(
            latest_text(&Latest::Unavailable, DE),
            "Nicht verf\u{fc}gbar"
        );
        assert!(latest_text(&Latest::Checking, EN).starts_with("Checking"));
        assert_eq!(
            patch_issue(&PatchStatus::Missing, EN).as_deref(),
            Some("Community Data Patch is missing")
        );
        assert_eq!(patch_issue(&PatchStatus::Recognized("x".into()), EN), None);
        assert_eq!(
            control_bar_installed_text(&PRESETS[0], EN),
            "Control Bar Pro installed for 1280 x 720."
        );
        assert_eq!(
            control_bar_removed_text(6, EN),
            "Control Bar Pro removed (6 files)."
        );
    }
}
