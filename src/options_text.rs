//! Localised strings of Options > Troubleshooting and Content & plugins that depend on runtime
//! values: integrity and map cache summaries, repair results. The diagnostics rows themselves are
//! in `diagnostics::view`.

use crate::{
    i18n::Language,
    integrity::IntegrityResult,
    mapcache::{MapCacheInspection, MapCacheRepairResult},
    ntr,
    settings::options::{ApplyError, Page},
    tr,
    version::PatchStatus,
};

/// The "latest release" lookup of the Community Patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Latest {
    Checking,
    Known(String),
    Unavailable,
}

pub fn latest_text(latest: &Latest, language: Language) -> String {
    match latest {
        Latest::Checking => tr!(language, "Checking\u{2026}").to_owned(),
        Latest::Known(version) => version.clone(),
        Latest::Unavailable => tr!(language, "Unavailable").to_owned(),
    }
}

/// The repair description of the patch status (it feeds the integrity summary).
pub fn patch_issue(status: &PatchStatus, language: Language) -> Option<String> {
    match status {
        PatchStatus::Missing => Some(tr!(language, "Community Data Patch is missing").to_owned()),
        PatchStatus::Unrecognized => Some(
            tr!(
                language,
                "Community Data Patch does not match any published release"
            )
            .to_owned(),
        ),
        _ => None,
    }
}

/// The "Installed version" pill of Content & plugins: the version when recognised, else a short
/// status that fits the pill. `None` while checking.
pub fn patch_installed(status: Option<&PatchStatus>, language: Language) -> (String, &'static str) {
    match status {
        None => (tr!(language, "Checking").to_owned(), "muted"),
        Some(PatchStatus::Recognized(version)) => (version.clone(), "green"),
        Some(PatchStatus::Missing) => {
            (tr!(language, "Missing - repair required").to_owned(), "tan")
        }
        Some(PatchStatus::Unrecognized) => (
            tr!(language, "Unrecognized - repair required").to_owned(),
            "danger",
        ),
        Some(PatchStatus::VerificationUnavailable) => {
            (tr!(language, "Present - not verified").to_owned(), "tan")
        }
    }
}

/// The repair recommendation of the patch plate: the patch issue, only while a repair is
/// recommended (`repair_recommended` already includes "the patch is turned on").
pub fn patch_repair_notice(
    status: Option<&PatchStatus>,
    repair_recommended: bool,
    language: Language,
) -> Option<String> {
    if !repair_recommended {
        return None;
    }
    let issue = patch_issue(status?, language)?;
    Some(tr!(language, "Repair recommended: {issue}.", issue))
}

/// Status pill for the managed maps.
pub fn maps_pill(integrity: &IntegrityResult, language: Language) -> (String, &'static str) {
    let missing = integrity.missing_managed_map_files;
    if missing > 0 {
        let text = tr!(language, "{missing} missing", missing);
        (text, "tan")
    } else if integrity.tracked_map_files == 0 {
        (tr!(language, "None tracked").to_owned(), "muted")
    } else {
        (tr!(language, "All present").to_owned(), "green")
    }
}

/// Status pill for `MapCache.ini`.
pub fn map_cache_pill(
    inspection: &MapCacheInspection,
    language: Language,
) -> (String, &'static str) {
    if !inspection.exists {
        (tr!(language, "Missing").to_owned(), "tan")
    } else if inspection.is_malformed {
        (tr!(language, "Malformed").to_owned(), "danger")
    } else if inspection.missing_initial_camera_positions > 0 {
        (tr!(language, "Incomplete").to_owned(), "tan")
    } else {
        (tr!(language, "Healthy").to_owned(), "green")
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
        issues.push(ntr!(
            language,
            "{n} managed map file is missing",
            "{n} managed map files are missing",
            missing
        ));
    }
    if let Some(issue) = patch_status.and_then(|s| patch_issue(s, language)) {
        issues.push(issue);
    }
    if !issues.is_empty() {
        let list = issues.join(". ");
        return tr!(language, "Repair recommended: {list}.", list);
    }
    match integrity.tracked_map_files {
        0 => tr!(language, "No managed maps are tracked yet.").to_owned(),
        n => ntr!(
            language,
            "{n} managed map file is tracked and present.",
            "{n} managed map files are tracked and present.",
            n
        ),
    }
}

pub fn diagnostics_ready(language: Language) -> &'static str {
    tr!(language, "Ready to check")
}

pub fn diagnostics_running(language: Language) -> &'static str {
    tr!(language, "Running checks\u{2026}")
}

pub fn diagnostics_cancelled(language: Language) -> &'static str {
    tr!(language, "Diagnostics cancelled.")
}

pub fn diagnostics_failed(language: Language) -> &'static str {
    tr!(
        language,
        "Diagnostics could not finish. Try again or ask for support."
    )
}

/// A settings page name as the tabs and the changed-pages list show it.
pub fn page_title(page: Page, language: Language) -> &'static str {
    match page {
        Page::Gameplay => tr!(language, "Gameplay"),
        Page::Display => tr!(language, "Display"),
        Page::Audio => tr!(language, "Audio"),
        Page::Social => tr!(language, "Social"),
    }
}

/// `Gameplay, Display`: the pages with unapplied changes.
pub fn changed_pages_text(pages: &[Page], language: Language) -> String {
    pages
        .iter()
        .map(|&page| page_title(page, language))
        .collect::<Vec<_>>()
        .join(language.list_separator())
}

pub fn settings_saved(language: Language) -> &'static str {
    tr!(language, "Settings saved")
}

pub fn settings_save_failed(error: &ApplyError, language: Language) -> String {
    tr!(language, "The settings could not be saved. {error}", error)
}

/// Apply stopped because a game changed these Options.ini keys while the page was open.
pub fn settings_changed_by_game(keys: &[&str], language: Language) -> String {
    let keys = keys.join(", ");
    tr!(
        language,
        "A game changed {keys} while this page was open. Apply again to overwrite them.",
        keys
    )
}

/// Why Apply is off: the game rewrites these files when it closes.
pub fn settings_game_running(language: Language) -> &'static str {
    tr!(
        language,
        "The game is running. Close it to apply changes: it rewrites these files when it exits."
    )
}

/// `settings.json could not be read`: defaults are staged and Apply replaces the file.
pub fn settings_unreadable(language: Language) -> &'static str {
    tr!(
        language,
        "settings.json could not be read. Defaults are staged: Apply replaces the file, Discard leaves it as it is."
    )
}

pub fn game_running_notice(language: Language) -> &'static str {
    tr!(language, "Close the game before repairing the map cache.")
}

/// Text and error flag for the line below "Repair map cache".
pub fn repair_result_text(result: &MapCacheRepairResult, language: Language) -> (String, bool) {
    if !result.errors.is_empty() {
        let detail = result.errors.join("; ");
        return (
            tr!(
                language,
                "The map cache could not be repaired: {detail}",
                detail
            ),
            true,
        );
    }
    if result.caches_examined == 0 {
        return (
            tr!(
                language,
                "The Documents folder of this game does not exist yet."
            )
            .to_owned(),
            false,
        );
    }
    if result.caches_changed == 0 {
        return (
            tr!(language, "The map cache is healthy. Nothing to repair.").to_owned(),
            false,
        );
    }
    if result.caches_rebuilt > 0 {
        return (
            tr!(
                language,
                "The map cache was reset. The game rebuilds it on the next start."
            )
            .to_owned(),
            false,
        );
    }
    let n = result.camera_positions_added;
    (
        ntr!(
            language,
            "Repaired {n} incomplete map entry.",
            "Repaired {n} incomplete map entries.",
            n
        ),
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapcache;

    const EN: Language = Language::English;
    const DE: Language = Language::German;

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
        assert_eq!(
            map_cache_pill(&inspection(None), EN),
            ("Missing".to_owned(), "tan")
        );
        assert_eq!(
            map_cache_pill(&inspection(Some("junk\n")), EN),
            ("Malformed".to_owned(), "danger")
        );
        assert_eq!(
            map_cache_pill(&inspection(Some("MapCache a\nEND\n")), EN),
            ("Incomplete".to_owned(), "tan")
        );
        assert_eq!(
            map_cache_pill(&inspection(Some("; ok\n")), DE),
            ("In Ordnung".to_owned(), "green")
        );

        let mut integrity = IntegrityResult {
            missing_managed_map_files: 0,
            tracked_map_files: 0,
            zero_hour_map_cache: inspection(Some("; ok\n")),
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
        let keys = ["ScrollFactor", "Gamma"];
        assert_eq!(
            settings_changed_by_game(&keys, EN),
            "A game changed ScrollFactor, Gamma while this page was open. Apply again to overwrite them."
        );
        assert!(settings_changed_by_game(&keys, DE).contains("ScrollFactor, Gamma"));
        assert_ne!(
            settings_changed_by_game(&keys, DE),
            settings_changed_by_game(&keys, EN)
        );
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
    }
}
