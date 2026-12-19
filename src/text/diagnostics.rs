use crate::{
    anticheat::eac::{EacError, EacStatus},
    launcher::main_page::{MainPage, Network},
    text::i18n::Language,
    tr,
};

/// The tuple holds the detail, the status label and a tone of `green` or `tan`.
pub type DiagText = (String, &'static str, &'static str);

fn checking_row(language: Language) -> DiagText {
    (
        tr!(language, "Checking the service…").to_owned(),
        tr!(language, "Checking"),
        "tan",
    )
}

pub fn network_row(page: &MainPage, language: Language) -> DiagText {
    match (&page.network, &page.protocol_label, page.latency_ms) {
        (Network::Online, Some(label), Some(ms)) => (
            format!("{label} · {ms} ms"),
            tr!(language, "Connected"),
            "green",
        ),
        (Network::Unavailable, ..) => (
            tr!(
                language,
                "The service did not answer; retrying automatically"
            )
            .to_owned(),
            tr!(language, "service" => "Unavailable"),
            "tan",
        ),
        _ => checking_row(language),
    }
}

/// A `None` status means the check is still running.
pub fn eac_row(status: Option<&EacStatus>, language: Language) -> DiagText {
    let Some(status) = status else {
        return checking_row(language);
    };
    match status {
        EacStatus::Installed => (
            tr!(language, "Installed for Generals Online.").to_owned(),
            tr!(language, "Installed"),
            "green",
        ),
        EacStatus::NotInstalled => (
            tr!(language, "Not installed for Generals Online.").to_owned(),
            tr!(language, "Not installed"),
            "tan",
        ),
        EacStatus::NotInstalledNoSetup => (
            tr!(
                language,
                "Not installed. Setup will be downloaded when needed."
            )
            .to_owned(),
            tr!(language, "Not installed"),
            "tan",
        ),
        EacStatus::RestartRequired { component } => (
            tr!(
                language,
                "Restart Windows to finish {component} setup.",
                component
            ),
            tr!(language, "Restart required"),
            "tan",
        ),
        EacStatus::CheckTimedOut => (
            tr!(
                language,
                "The service check timed out. Reopen Options to retry."
            )
            .to_owned(),
            tr!(language, "Unknown"),
            "tan",
        ),
        EacStatus::CheckFailed => (
            tr!(
                language,
                "Unable to check the service. Reopen Options to retry."
            )
            .to_owned(),
            tr!(language, "Unknown"),
            "tan",
        ),
    }
}

/// The button is disabled while the state is unknown, a restart is pending or a change is running.
pub fn eac_action(
    status: Option<&EacStatus>,
    busy: bool,
    language: Language,
) -> (&'static str, bool) {
    if busy {
        return (tr!(language, "Working…"), false);
    }
    match status {
        Some(EacStatus::Installed | EacStatus::CheckTimedOut | EacStatus::CheckFailed) => {
            (tr!(language, "Repair"), true)
        }
        Some(EacStatus::NotInstalled | EacStatus::NotInstalledNoSetup) => {
            (tr!(language, "Install"), true)
        }
        Some(EacStatus::RestartRequired { .. }) => (tr!(language, "Restart required"), false),
        None => (tr!(language, "Install"), false),
    }
}

pub fn eac_error_text(error: &EacError, language: Language) -> String {
    match error {
        EacError::GameRunning => tr!(language, "Close the game before changing Easy Anti-Cheat.")
        .to_owned(),
        EacError::UacCancelled => tr!(language, "Cancelled. Administrator permission is needed to change Easy Anti-Cheat.")
        .to_owned(),
        EacError::SetupMissing => tr!(language, "The Easy Anti-Cheat setup is not available.")
        .to_owned(),
        EacError::SetupDownload(_) => tr!(language, "The Easy Anti-Cheat setup could not be downloaded. Check your connection and try again.")
        .to_owned(),
        EacError::NotVerified => tr!(language, "Setup finished, but the service state could not be verified. Reopen Options to check again.")
        .to_owned(),
        EacError::FilesInUse => tr!(language, "An Easy Anti-Cheat file of the game is in use. Close the game and try again.")
        .to_owned(),
        EacError::FilesMissing => tr!(language, "The game's Easy Anti-Cheat files are missing or damaged. Use Repair in Troubleshooting to download them again.")
        .to_owned(),
        other => format!(
            "{}: {other}",
            tr!(language, "Easy Anti-Cheat change failed")
        ),
    }
}

/// An install click while no Generals Online client is installed: Easy Anti-Cheat is set up for one.
pub fn eac_needs_client_text(language: Language) -> &'static str {
    tr!(
        language,
        "Install the game first. Easy Anti-Cheat is set up for the game."
    )
}

pub fn eac_done_text(status: &EacStatus, language: Language) -> &'static str {
    match status {
        EacStatus::RestartRequired { .. } => {
            tr!(language, "Restart Windows to finish Easy Anti-Cheat setup.")
        }
        _ => tr!(language, "Easy Anti-Cheat is up to date."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
