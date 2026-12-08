//! Static UI copy lives in the Slint files, so this module holds only text built from runtime values.

use crate::{
    game::version::PatchStatus,
    ntr,
    settings::options::{ApplyError, Page},
    text::i18n::Language,
    tr,
};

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

/// The repair description of the patch status, which also feeds the integrity summary.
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

/// The short status fits the pill, and `None` means the check is still running.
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

/// `repair_recommended` already includes whether the patch is turned on.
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

pub fn page_title(page: Page, language: Language) -> &'static str {
    match page {
        Page::Gameplay => tr!(language, "Gameplay"),
        Page::Display => tr!(language, "Display"),
        Page::Audio => tr!(language, "Audio"),
        Page::Social => tr!(language, "Social"),
    }
}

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

pub fn settings_changed_by_game(keys: &[&str], language: Language) -> String {
    let keys = keys.join(", ");
    tr!(
        language,
        "A game changed {keys} while this page was open. Apply again to overwrite them.",
        keys
    )
}

pub fn settings_game_running(language: Language) -> &'static str {
    tr!(
        language,
        "The game is running. Close it to apply changes: it rewrites these files when it exits."
    )
}

pub fn settings_unreadable(language: Language) -> &'static str {
    tr!(
        language,
        "settings.json could not be read. Defaults are staged: Apply replaces the file, Discard leaves it as it is."
    )
}

/// The client half of the Repair line: how many clients were installed again, or which one
/// stopped the repair and why.
pub fn repair_clients_text(
    done: usize,
    failed: Option<(&str, &str)>,
    language: Language,
) -> String {
    match failed {
        Some((client, detail)) => tr!(
            language,
            "The repair stopped at {client}: {detail}",
            client,
            detail
        ),
        None if done == 0 => tr!(
            language,
            "No Generals Online client is installed, so no client was installed again."
        )
        .to_owned(),
        None => ntr!(
            language,
            "Installed {n} Generals Online client again.",
            "Installed {n} Generals Online clients again.",
            done
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EN: Language = Language::English;
    const DE: Language = Language::German;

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
