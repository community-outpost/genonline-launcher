use crate::{
    game::version::PatchStatus,
    launcher::main_page::{MainPage, Network, View},
    text::i18n::Language,
    tr,
};

/// The version, the pre-release tag and the build count of a release id are kept.
/// The commit and the `signed` mark are left to the tooltip.
/// An id of another shape is shown as it is.
pub fn readable_release(id: &str) -> String {
    let mut parts = id.split('-');
    let version = parts.next().unwrap_or_default();
    let is_version = version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    if !is_version {
        return id.to_owned();
    }
    let (mut tag, mut build) = (None, None);
    for part in parts {
        if part.bytes().all(|byte| byte.is_ascii_digit()) && !part.is_empty() {
            build = Some(part);
        } else if part == "signed"
            || (part.len() >= 8
                && part.starts_with('g')
                && part[1..].bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            // The commit and the mark of a signed build.
        } else if tag.is_none() {
            tag = Some(part);
        }
    }
    let mut text = version.to_owned();
    if let Some(tag) = tag {
        text.push(' ');
        text.push_str(tag);
    }
    if let Some(build) = build {
        text.push_str(&format!(" (build {build})"));
    }
    text
}

/// The second value is the full release id for the tooltip.
pub fn test_release_label(
    installed: Option<&str>,
    client_release: Option<&str>,
    language: Language,
) -> (String, String) {
    match (installed, client_release) {
        (Some(id), _) => (
            language.isolate(&readable_release(id)).into_owned(),
            id.to_owned(),
        ),
        (None, Some(release)) => (language.isolate(release).into_owned(), String::new()),
        (None, None) => (tr!(language, "Not installed").to_owned(), String::new()),
    }
}

pub fn release_label(release: Option<&str>, language: Language) -> String {
    match release {
        Some(v) => language.isolate(v).into_owned(),
        None => tr!(language, "Not installed").to_owned(),
    }
}

pub fn patch_pill(status: &PatchStatus, language: Language) -> (String, &'static str) {
    match status {
        PatchStatus::Recognized(v) => (language.isolate(v).into_owned(), "green"),
        PatchStatus::Missing => (tr!(language, "Missing").to_owned(), "tan"),
        PatchStatus::Unrecognized => (tr!(language, "Unrecognized").to_owned(), "danger"),
        PatchStatus::VerificationUnavailable => {
            (tr!(language, "Could not verify").to_owned(), "tan")
        }
    }
}

pub fn play_label(language: Language) -> &'static str {
    tr!(language, "Play")
}

pub fn running_label(language: Language) -> &'static str {
    tr!(language, "Game running")
}

pub fn storage_note(data_dir: Option<&std::path::Path>, language: Language) -> String {
    match data_dir {
        Some(path) => format!(
            "{}: {}",
            tr!(language, "Test data folder"),
            language.isolate(&path.display().to_string())
        ),
        None => String::new(),
    }
}

/// The startup notice while a Windows restart is pending.
pub fn restart_notice(component: &str, language: Language) -> String {
    tr!(
        language,
        "Restart Windows to finish {component} setup. EAC-protected play is unavailable until then.",
        component
    )
}

pub fn format_count(value: i32, language: Language) -> String {
    let digits = value.max(0).to_string();
    let separator = language.group_separator();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push_str(separator);
        }
        out.push(ch);
    }
    out
}

/// The live pill of the hero when there are no counters to show. Empty hides it.
pub fn home_note(view: View, language: Language) -> &'static str {
    match view {
        View::Online | View::GameRunning => "",
        View::Checking => tr!(language, "Checking…"),
        View::Unavailable => tr!(language, "Online services unavailable"),
    }
}

pub fn play_offline_label(language: Language) -> &'static str {
    tr!(language, "Play offline")
}

pub fn play_button_label(page: &MainPage, language: Language) -> &'static str {
    if page.game_running {
        running_label(language)
    } else if page.network == Network::Unavailable {
        play_offline_label(language)
    } else {
        play_label(language)
    }
}

pub fn format_mb(bytes: u64, language: Language) -> String {
    #[allow(clippy::cast_precision_loss)]
    let text = format!("{:.1}", bytes as f64 / 1024.0 / 1024.0);
    if language.decimal_comma() {
        text.replace('.', ",")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fact_labels() {
        assert_eq!(release_label(Some("240117"), Language::English), "240117");
        assert_eq!(release_label(None, Language::English), "Not installed");
        assert_eq!(release_label(None, Language::German), "Nicht installiert");
        assert_eq!(
            patch_pill(&PatchStatus::Unrecognized, Language::English).1,
            "danger"
        );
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
    fn a_release_id_reads_as_the_version_the_tag_and_the_build() {
        for (id, readable) in [
            (
                "2026.11.0-rc.1-10-gbefb25f5f9-signed",
                "2026.11.0 rc.1 (build 10)",
            ),
            ("2026.11.0-rc.1-10-gbefb25f5f9", "2026.11.0 rc.1 (build 10)"),
            ("2026.11.0-rc.1", "2026.11.0 rc.1"),
            ("2026.11.0-10-gabcdef0123", "2026.11.0 (build 10)"),
            ("2026.11.0", "2026.11.0"),
            ("nightly-42", "nightly-42"),
            ("", ""),
        ] {
            assert_eq!(readable_release(id), readable, "{id}");
        }
    }

    #[test]
    fn the_test_channel_shows_its_release_and_keeps_the_full_id_for_the_tooltip() {
        let id = "2026.11.0-rc.1-10-gbefb25f5f9-signed";
        let english = Language::English;
        assert_eq!(
            test_release_label(Some(id), Some("2026.11.0"), english),
            ("2026.11.0 rc.1 (build 10)".to_owned(), id.to_owned())
        );
        // Without a pointer's release the client in the game folder says what it is.
        assert_eq!(
            test_release_label(None, Some("2026.11.0"), english),
            ("2026.11.0".to_owned(), String::new())
        );
        assert_eq!(
            test_release_label(None, None, english),
            ("Not installed".to_owned(), String::new())
        );
    }
}
