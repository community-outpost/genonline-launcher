use crate::{launcher::install::Elevation, text::i18n::Language, tr};

/// One line per exe with its harmful settings, under the sentence that says why they matter.
pub fn all_users_compat_detail(findings: &[(String, Vec<String>)], language: Language) -> String {
    let mut text = tr!(
        language,
        "Windows is set to run these programs with compatibility settings for all users, which stops Easy Anti-Cheat from starting the game:"
    )
    .to_owned();
    for (exe, tokens) in findings {
        text.push_str(&format!("\n{exe}: {}", tokens.join(", ")));
    }
    text
}

/// Why the elevated repair did not remove the settings.
pub enum CompatRepairError {
    Elevation(Elevation),
    /// The helper ran and reported the job as failed, with its reason.
    Job(String),
    /// The helper reported success but a fresh read still finds these entries.
    Remaining(Vec<(String, Vec<String>)>),
}

pub fn compat_repair_error_text(error: &CompatRepairError, language: Language) -> String {
    match error {
        CompatRepairError::Elevation(Elevation::Declined) => tr!(
            language,
            "Administrator permission was declined. The settings were not changed."
        )
        .to_owned(),
        CompatRepairError::Elevation(Elevation::Failed(why)) | CompatRepairError::Job(why) => {
            tr!(language, "The repair failed: {why}", why)
        }
        CompatRepairError::Remaining(findings) => {
            let mut text =
                tr!(language, "These settings are still there after the repair:").to_owned();
            for (exe, tokens) in findings {
                text.push_str(&format!("\n{exe}: {}", tokens.join(", ")));
            }
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_detail_names_each_exe_and_its_settings() {
        let findings = vec![(
            r"C:\G\genonline_zerohour.exe".to_owned(),
            vec!["RUNASADMIN".to_owned(), "WINXPSP3".to_owned()],
        )];
        let text = all_users_compat_detail(&findings, Language::English);
        assert!(text.ends_with("\nC:\\G\\genonline_zerohour.exe: RUNASADMIN, WINXPSP3"));
        let remaining =
            compat_repair_error_text(&CompatRepairError::Remaining(findings), Language::English);
        assert!(remaining.contains("RUNASADMIN, WINXPSP3"));
    }

    #[test]
    fn every_failure_has_its_reason() {
        let declined = compat_repair_error_text(
            &CompatRepairError::Elevation(Elevation::Declined),
            Language::English,
        );
        assert!(declined.contains("declined"));
        let failed = compat_repair_error_text(
            &CompatRepairError::Job("access denied".into()),
            Language::English,
        );
        assert_eq!(failed, "The repair failed: access denied");
    }
}
