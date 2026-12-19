use super::{errors::disk_full_text, home_view::download_fraction};
use crate::{
    launcher::main_page::{RuntimeStage, RuntimeState},
    platform::vcruntime::{
        RuntimeOutcome, RuntimeReport, RuntimeStatus, RuntimeVersion, offered_action,
    },
    text::i18n::Language,
    tr,
    updater::UpdateError,
};

pub(super) fn runtime_busy_label(state: &RuntimeState, language: Language) -> String {
    match state {
        RuntimeState::Installing {
            stage: RuntimeStage::Downloading { received, total },
            ..
        } => {
            let (_, percent) = download_fraction(*received, *total);
            tr!(language, "Downloading · {percent}%", percent)
        }
        RuntimeState::Installing {
            stage: RuntimeStage::Verifying,
            ..
        } => tr!(language, "Verifying…").to_owned(),
        RuntimeState::Installing {
            stage: RuntimeStage::WaitingForPermission,
            ..
        } => tr!(language, "Waiting for permission").to_owned(),
        _ => tr!(language, "Installing…").to_owned(),
    }
}

pub fn runtime_error_text(error: &UpdateError, language: Language) -> String {
    match error {
        UpdateError::Download(_) | UpdateError::ManifestUnavailable(_) => tr!(
            language,
            "The game runtime could not be downloaded. Check your connection and try again."
        )
        .to_owned(),
        UpdateError::Verification(_) => tr!(
            language,
            "The game runtime download was damaged (size or checksum mismatch). Try again."
        )
        .to_owned(),
        UpdateError::RuntimeNewerThanPackage { installed, package } => tr!(
            language,
            "The Visual C++ runtime files are damaged, and the installed version {installed} is newer than the one the launcher carries ({package}). Repair \"Microsoft Visual C++ v14 Redistributable (x86)\" in Windows Settings > Apps, or reinstall it from Microsoft.",
            installed,
            package
        ),
        UpdateError::UacCancelled => tr!(
            language,
            "Administrator permission was declined. The game runtime was not installed."
        )
        .to_owned(),
        UpdateError::GameRunning => tr!(
            language,
            "Close the game before installing the game runtime."
        )
        .to_owned(),
        UpdateError::DiskFull(_) => disk_full_text(language).to_owned(),
        UpdateError::Cancelled => tr!(language, "Cancelled.").to_owned(),
        other => format!(
            "{}: {other}",
            tr!(language, "The game runtime could not be installed")
        ),
    }
}

/// The helper's report of a failed runtime setup comes from `last-update-result.json`.
pub fn runtime_failure_text(report: &RuntimeReport, language: Language) -> String {
    // Short: the home shows it on one line of the play bar.
    match (&report.message, report.outcome) {
        (Some(detail), _) => format!("{}: {detail}", tr!(language, "Runtime setup failed")),
        (None, RuntimeOutcome::Failed(crate::platform::vcruntime::ANOTHER_INSTALL_RUNNING)) => tr!(
            language,
            "Another installation is running. Wait for it to finish, then try again."
        )
        .to_owned(),
        (None, RuntimeOutcome::Failed(code)) => {
            tr!(language, "Runtime setup failed (exit code {code})", code)
        }
        (None, _) => String::new(),
    }
}

/// The flag is true for an error.
pub fn runtime_result_line(report: &RuntimeReport, language: Language) -> (String, bool) {
    match report.outcome {
        RuntimeOutcome::Installed => (
            tr!(language, "The Visual C++ runtime is up to date.").to_owned(),
            false,
        ),
        RuntimeOutcome::RestartRequired => (
            tr!(
                language,
                "Restart Windows to finish the Visual C++ runtime setup."
            )
            .to_owned(),
            false,
        ),
        RuntimeOutcome::Cancelled => (
            tr!(
                language,
                "Cancelled. The Visual C++ runtime was not installed."
            )
            .to_owned(),
            false,
        ),
        RuntimeOutcome::Failed(_) => (runtime_failure_text(report, language), true),
    }
}

pub type RuntimeRow = (String, String, &'static str);

/// A `None` status means the check is still running.
/// `minimum` is the configured minimum version, shown for an outdated runtime.
pub fn runtime_row(
    status: Option<&RuntimeStatus>,
    minimum: &str,
    language: Language,
) -> RuntimeRow {
    match status {
        None => (
            tr!(language, "Checking the registry…").to_owned(),
            tr!(language, "Checking").to_owned(),
            "tan",
        ),
        Some(RuntimeStatus::Present { version }) => (
            tr!(language, "Microsoft Visual C++ runtime for Zero Hour.").to_owned(),
            // The pill carries the version: the row has room for one short value.
            tr!(language, "Installed {version}", version),
            "green",
        ),
        Some(RuntimeStatus::Outdated { version }) => (
            tr!(
                language,
                "Version {version} is older than the required {minimum}.",
                version,
                minimum
            ),
            tr!(language, "Outdated").to_owned(),
            "tan",
        ),
        Some(RuntimeStatus::Missing) => (
            tr!(
                language,
                "Zero Hour needs the Microsoft Visual C++ runtime (x86)."
            )
            .to_owned(),
            tr!(language, "Missing").to_owned(),
            "tan",
        ),
    }
}

/// The button is disabled while the state is unknown or a change is running.
pub fn runtime_action(
    status: Option<&RuntimeStatus>,
    busy: bool,
    package: RuntimeVersion,
    language: Language,
) -> (&'static str, bool) {
    if busy {
        return (tr!(language, "Working…"), false);
    }
    let offered = status.and_then(|status| offered_action(status, package));
    match status {
        Some(RuntimeStatus::Present { .. }) => (tr!(language, "Repair"), offered.is_some()),
        Some(RuntimeStatus::Missing | RuntimeStatus::Outdated { .. }) => {
            (tr!(language, "Install"), offered.is_some())
        }
        None => (tr!(language, "Install"), false),
    }
}

/// Install or Repair pressed before the registry check or the launcher's own update check answered.
pub fn runtime_not_ready_text(language: Language) -> &'static str {
    tr!(
        language,
        "The launcher is still getting ready. Try again in a moment."
    )
}

pub fn runtime_unavailable_text(language: Language) -> &'static str {
    tr!(
        language,
        "The runtime cannot be changed while the game runs or an update is being installed."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_running_setup_is_named() {
        let busy = RuntimeReport::from_outcome(RuntimeOutcome::Failed(1618));
        assert_eq!(
            runtime_failure_text(&busy, Language::English),
            "Another installation is running. Wait for it to finish, then try again."
        );
        let other = RuntimeReport::from_outcome(RuntimeOutcome::Failed(1603));
        assert_eq!(
            runtime_failure_text(&other, Language::English),
            "Runtime setup failed (exit code 1603)"
        );
    }

    fn version() -> crate::platform::vcruntime::RuntimeVersion {
        crate::platform::vcruntime::RuntimeVersion::new(14, 51, 36247)
    }

    #[test]
    fn the_troubleshooting_runtime_row_covers_every_status_in_both_languages() {
        let present = RuntimeStatus::Present { version: version() };
        let outdated = RuntimeStatus::Outdated {
            version: crate::platform::vcruntime::RuntimeVersion::new(14, 30, 1),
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
        let package = version();
        assert_eq!(
            runtime_action(Some(&present), false, package, Language::English),
            ("Repair", true)
        );
        assert_eq!(
            runtime_action(
                Some(&RuntimeStatus::Missing),
                false,
                package,
                Language::German
            ),
            ("Installieren", true)
        );
        let older = crate::platform::vcruntime::RuntimeVersion::new(14, 29, 30139);
        assert_eq!(
            runtime_action(
                Some(&RuntimeStatus::Outdated { version: older }),
                false,
                package,
                Language::English
            ),
            ("Install", true)
        );
        assert!(!runtime_action(None, false, package, Language::English).1);
        assert!(!runtime_action(Some(&present), true, package, Language::English).1);
        // A runtime newer than the package is never repaired with the older one.
        let older_package = crate::platform::vcruntime::RuntimeVersion::new(14, 44, 35211);
        assert_eq!(
            runtime_action(Some(&present), false, older_package, Language::English),
            ("Repair", false)
        );
    }

    #[test]
    fn runtime_errors_and_reports_are_readable() {
        use crate::platform::vcruntime::RuntimeReport;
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

    #[test]
    fn a_runtime_newer_than_the_package_names_both_versions() {
        let text = runtime_error_text(
            &UpdateError::RuntimeNewerThanPackage {
                installed: "14.51.36247".into(),
                package: "14.44.35211".into(),
            },
            Language::English,
        );
        assert!(
            text.contains("14.51.36247")
                && text.contains("14.44.35211")
                && text.contains("Windows Settings"),
            "{text}"
        );
    }
}
