use super::home_view::{download_fraction, fraction_f32};
use crate::{
    launcher::main_page::{LauncherAction, LauncherStage, LauncherUpdate, MainPage},
    text::i18n::Language,
    tr,
    updater::selfupdate::FailureKind,
};

/// The launcher update banner across the top of the window.
/// It is the only place the launcher update shows, so Play and the line under it stay the game's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LauncherBanner {
    pub text: String,
    /// `muted`, `tan` or `danger`.
    pub tone: &'static str,
    /// The download, 0..=1.
    pub progress: Option<f32>,
    /// The button label, empty for none.
    pub action: String,
    pub action_enabled: bool,
}

fn launcher_failure_reason(reason: FailureKind, language: Language) -> &'static str {
    match reason {
        FailureKind::Download => tr!(language, "The download did not finish."),
        FailureKind::Signature => {
            tr!(language, "The downloaded file failed the signature check.")
        }
        FailureKind::Disk => tr!(language, "The new launcher could not be saved to the disk."),
        FailureKind::GameRunning => tr!(language, "Close the game and try again."),
        FailureKind::Other => tr!(language, "Something unexpected went wrong."),
    }
}

/// `None` hides the banner.
pub fn launcher_banner(page: &MainPage, language: Language) -> Option<LauncherBanner> {
    let mut banner = match &page.launcher {
        LauncherUpdate::Required(version) => LauncherBanner {
            text: tr!(
                language,
                "New launcher version {version} available",
                version = version.short()
            ),
            tone: "tan",
            ..LauncherBanner::default()
        },
        LauncherUpdate::Updating {
            version,
            stage: LauncherStage::Downloading { received, total },
        } => {
            let (_, percent) = download_fraction(*received, *total);
            LauncherBanner {
                text: tr!(
                    language,
                    "Downloading launcher version {version} · {percent}%",
                    version = version.short(),
                    percent
                ),
                tone: "muted",
                progress: Some(fraction_f32(*received, *total)),
                ..LauncherBanner::default()
            }
        }
        LauncherUpdate::Updating {
            version,
            stage: LauncherStage::Verifying,
        } => LauncherBanner {
            text: tr!(
                language,
                "Checking launcher version {version}…",
                version = version.short()
            ),
            tone: "muted",
            progress: Some(1.0),
            ..LauncherBanner::default()
        },
        LauncherUpdate::Updating {
            stage: LauncherStage::Restarting { seconds },
            ..
        } => LauncherBanner {
            text: tr!(
                language,
                "The launcher restarts in {seconds} s to finish installing",
                seconds
            ),
            tone: "tan",
            ..LauncherBanner::default()
        },
        LauncherUpdate::Failed { reason, .. } => LauncherBanner {
            text: format!(
                "{} {}",
                tr!(language, "The new launcher version could not be installed."),
                launcher_failure_reason(*reason, language)
            ),
            tone: "danger",
            ..LauncherBanner::default()
        },
        LauncherUpdate::Idle
        | LauncherUpdate::Checking
        | LauncherUpdate::UpToDate
        | LauncherUpdate::Unavailable => return None,
    };
    if let Some((action, enabled)) = page.launcher_action() {
        banner.action = match action {
            LauncherAction::Update => tr!(language, "Install"),
            LauncherAction::Retry => tr!(language, "Retry"),
            LauncherAction::RestartNow => tr!(language, "Restart now"),
        }
        .to_owned();
        banner.action_enabled = enabled;
    }
    Some(banner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each launcher update state has its banner, and nothing shows while the launcher is current.
    #[test]
    fn the_launcher_banner_in_both_languages() {
        use crate::{launcher::main_page::Event, updater::Progress, updater::selfupdate::Version};
        let v = Version([1, 0, 14, 0]);
        let mut page = MainPage::default();
        assert_eq!(launcher_banner(&page, Language::English), None);

        page.launcher = LauncherUpdate::Required(v);
        let banner = launcher_banner(&page, Language::English).unwrap();
        assert_eq!(banner.text, "New launcher version 1.0.14 available");
        assert_eq!(
            (banner.action.as_str(), banner.action_enabled),
            ("Install", true)
        );

        page.launcher = LauncherUpdate::Updating {
            version: v,
            stage: LauncherStage::Downloading {
                received: 42,
                total: 100,
            },
        };
        let banner = launcher_banner(&page, Language::English).unwrap();
        assert_eq!(banner.text, "Downloading launcher version 1.0.14 · 42%");
        assert_eq!(banner.progress, Some(0.42));
        assert_eq!(banner.action, "");
        assert_eq!(
            launcher_banner(&page, Language::German).unwrap().text,
            "Launcher-Version 1.0.14 wird geladen · 42 %"
        );
        page.reduce(Event::LauncherProgress(Progress::Verifying));
        page.reduce(Event::LauncherRestarting);
        let banner = launcher_banner(&page, Language::English).unwrap();
        assert_eq!(
            banner.text,
            "The launcher restarts in 5 s to finish installing"
        );
        assert_eq!(
            (banner.action.as_str(), banner.action_enabled),
            ("Restart now", true)
        );

        for (reason, sentence) in [
            (FailureKind::Download, "The download did not finish."),
            (
                FailureKind::Signature,
                "The downloaded file failed the signature check.",
            ),
            (
                FailureKind::Disk,
                "The new launcher could not be saved to the disk.",
            ),
            (FailureKind::GameRunning, "Close the game and try again."),
            (FailureKind::Other, "Something unexpected went wrong."),
        ] {
            page.launcher = LauncherUpdate::Failed { version: v, reason };
            let banner = launcher_banner(&page, Language::English).unwrap();
            assert_eq!(
                banner.text,
                format!("The new launcher version could not be installed. {sentence}")
            );
            assert_eq!(banner.tone, "danger");
            assert_eq!(
                (banner.action.as_str(), banner.action_enabled),
                ("Retry", true)
            );
            for language in [Language::German, Language::Russian, Language::Arabic] {
                let translated = launcher_banner(&page, language).unwrap();
                assert_ne!(translated.text, banner.text, "{reason:?} {language:?}");
                assert_ne!(translated.action, banner.action, "{reason:?} {language:?}");
            }
        }
    }
}
