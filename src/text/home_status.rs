use super::{
    errors::{SpawnCause, closed_early_text, launch_error_text, missing_part, spawn_cause},
    folder::validation_text,
    home_view::Starting,
    labels::patch_pill,
};
use crate::{
    anticheat::eac::EacStatus,
    game::{
        launch::LaunchError,
        version::{self, PatchStatus},
    },
    launcher::{
        app_state::{Home, Validation},
        main_page::{MainPage, RuntimeState},
    },
    text::i18n::Language,
    tr,
};

/// The big button is the fix the launcher knows works, and the small Repair link is only a second try when the cause is unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchFix {
    /// Unknown cause (an exit code, a crash, a refused start): Play stays, with a Repair link.
    Unknown,
    /// A file of the installation is missing: the button becomes Repair, and Play would fail.
    Repair,
    /// Only a Windows restart helps, which the launcher cannot do: Play stays, no link.
    Restart,
    /// The game folder link no longer leads to the game: Play stays, no link.
    Folder,
    /// A mod is missing or broken, which Repair does not touch: Play stays, no link.
    Mod,
}

/// A failure the home reports until the next successful launch (the line under the button).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeError {
    /// The game did not start: the line says "Launch failed", with `fix` deciding the button.
    pub launch: bool,
    pub fix: LaunchFix,
    pub title: String,
    pub body: String,
}

impl HomeError {
    pub fn launch(error: &LaunchError, language: Language) -> Self {
        Self {
            launch: true,
            fix: match error {
                LaunchError::ExecutableMissing(_) => LaunchFix::Repair,
                LaunchError::RestartRequired(_) => LaunchFix::Restart,
                LaunchError::Spawn(error) => match spawn_cause(error) {
                    SpawnCause::Elevation
                    | SpawnCause::Antivirus
                    | SpawnCause::Missing
                    | SpawnCause::Damaged => LaunchFix::Repair,
                    SpawnCause::Denied | SpawnCause::Other => LaunchFix::Unknown,
                },
            },
            title: tr!(language, "Could not start the game").to_owned(),
            body: launch_error_text(error, language),
        }
    }

    /// The game processes ended before its window showed, from a crash at start-up or a bootstrapper that gave up without a log.
    /// The game's own exit code, when known, says more.
    pub fn closed_while_starting(exit: Option<i32>, language: Language) -> Self {
        Self {
            launch: true,
            fix: match exit {
                Some(code) if missing_part(code) => LaunchFix::Repair,
                _ => LaunchFix::Unknown,
            },
            title: String::new(),
            body: closed_early_text(exit, language),
        }
    }

    /// The code and text are Epic's and are not translated, and the codes are not a documented contract, so the cause counts as unknown.
    pub fn anticheat(code: u32, text: &str) -> Self {
        Self {
            launch: true,
            fix: LaunchFix::Unknown,
            title: String::new(),
            body: format!("Easy Anti-Cheat {code}: {text}"),
        }
    }

    /// The game folder link leads to a folder setup would refuse.
    pub fn folder(error: Validation, language: Language) -> Self {
        Self {
            launch: true,
            fix: LaunchFix::Folder,
            title: tr!(language, "Could not start the game").to_owned(),
            body: validation_text(error, language).to_owned(),
        }
    }

    /// Play fetches the community patch before the game starts.
    pub fn patch_downloading(language: Language) -> Self {
        Self {
            launch: false,
            fix: LaunchFix::Unknown,
            title: tr!(language, "Downloading the community patch").to_owned(),
            body: tr!(language, "The game starts once it is in place.").to_owned(),
        }
    }

    /// A turned on patch that is not in place stops the game, and Play tries again.
    pub fn patch_failed(why: &str, language: Language) -> Self {
        Self {
            launch: true,
            fix: LaunchFix::Unknown,
            title: tr!(language, "Could not start the game").to_owned(),
            body: tr!(
                language,
                "The community patch could not be installed ({why}). Turn it off for this playset in Playsets or press Play to try again.",
                why
            ),
        }
    }

    /// An active mod, patch or add-on that is not installed stops the game.
    pub fn mod_missing(name: &str, language: Language) -> Self {
        Self::mod_problem(
            tr!(language, "{name} is not installed.", name),
            tr!(language, "Install it again or turn it off in Add-ons."),
            language,
        )
    }

    /// An active mod, patch or add-on that could not be repaired, for the reason in the sentence
    /// `why`, stops the game, and Play tries again.
    pub fn mod_failed(name: &str, why: &str, language: Language) -> Self {
        Self::mod_problem(
            format!(
                "{} {why}",
                tr!(language, "{name} could not be repaired.", name)
            ),
            tr!(language, "Press Play to try again or turn it off."),
            language,
        )
    }

    fn mod_problem(what: String, next: &str, language: Language) -> Self {
        Self {
            launch: true,
            fix: LaunchFix::Mod,
            title: tr!(language, "Could not start the game").to_owned(),
            body: format!("{what} {next}"),
        }
    }

    /// Install, Update or Repair put the client in place but not the community patch the
    /// profile loads. Play stays, and fetches the patch again.
    pub fn patch_install_failed(why: &str, language: Language) -> Self {
        Self {
            launch: false,
            fix: LaunchFix::Unknown,
            title: tr!(language, "Could not install the community patch").to_owned(),
            body: why.to_owned(),
        }
    }

    pub fn channel(error: &dyn std::fmt::Display, language: Language) -> Self {
        Self {
            launch: false,
            fix: LaunchFix::Unknown,
            title: tr!(language, "Could not save the channel").to_owned(),
            body: error.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HomeFacts<'a> {
    pub installation: Option<&'a Home>,
    pub eac_service: Option<&'a EacStatus>,
    /// The anti-cheat setup is running (its button is busy).
    pub eac_busy: bool,
    /// Why the last anti-cheat install or repair failed. Play stays off until it succeeds.
    pub eac_error: Option<&'a str>,
    pub error: Option<&'a HomeError>,
    /// The game's name for the lines that name it ("Zero Hour" when empty).
    pub game: &'a str,
    /// The release Play starts, as the client selector shows it, and with `test_channel` it is the Ready line.
    pub release: Option<&'a str>,
    pub test_channel: bool,
    /// The game was started and its window is not visible yet.
    pub starting: Option<Starting>,
    /// Stop was clicked once: the next click ends the game.
    pub stop_armed: bool,
    /// The player stopped the game this long ago (Stop now), since the last launch.
    pub stopped: Option<std::time::Duration>,
    /// The name of the other game, when a client of it runs. The Ready line names it.
    pub other_running: Option<&'a str>,
}

/// How long the line keeps "{game} stopped" once the update check after the game is done.
pub(super) const STOPPED_FOR: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anticheat<'a> {
    /// The game folder or the service check has not answered yet.
    Checking,
    Ready,
    /// The Windows service is not installed.
    NotInstalled,
    /// The provider's plugin files are not in the game folder.
    FilesMissing,
    /// The Easy Anti-Cheat launcher an online launch starts is not in the game folder: Play
    /// would fail with "was not found".
    LauncherMissing(&'a str),
    RestartRequired(&'a str),
    /// The service check timed out or failed.
    Unknown,
}

/// Healthy only when the provider's files are there, the launcher the launch needs exists and,
/// for Easy Anti-Cheat, the service is installed and needs no restart.
pub fn anticheat_health<'a>(facts: &HomeFacts<'a>) -> Anticheat<'a> {
    let Some(home) = facts.installation else {
        return Anticheat::Checking;
    };
    if let Some(EacStatus::RestartRequired { component }) = facts.eac_service {
        return Anticheat::RestartRequired(component.as_str());
    }
    // The launcher the launch starts comes first: without it Play fails, so no "Play anyway".
    if let Some(file) = home.eac_launcher.as_ref().filter(|file| !file.present) {
        return Anticheat::LauncherMissing(file.name.as_str());
    }
    if !home.anticheat_available {
        return Anticheat::FilesMissing;
    }
    // The built-in provider has no service to check.
    if !crate::settings::json::is_easy_anticheat_value(&home.anticheat_provider) {
        return Anticheat::Ready;
    }
    match facts.eac_service {
        None => Anticheat::Checking,
        Some(EacStatus::Installed) => Anticheat::Ready,
        Some(EacStatus::NotInstalled | EacStatus::NotInstalledNoSetup) => Anticheat::NotInstalled,
        // `RestartRequired` returned above.
        Some(
            EacStatus::CheckTimedOut | EacStatus::CheckFailed | EacStatus::RestartRequired { .. },
        ) => Anticheat::Unknown,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusValue {
    pub value: String,
    pub warn: bool,
}

pub(super) fn status_value(value: impl Into<String>, warn: bool) -> StatusValue {
    StatusValue {
        value: value.into(),
        warn,
    }
}

pub(super) fn anticheat_value(health: Anticheat<'_>, language: Language) -> StatusValue {
    match health {
        Anticheat::Checking => status_value(tr!(language, "Checking…"), false),
        Anticheat::Ready => status_value(tr!(language, "Ready"), false),
        Anticheat::NotInstalled | Anticheat::FilesMissing | Anticheat::LauncherMissing(_) => {
            status_value(tr!(language, "Not installed"), true)
        }
        Anticheat::RestartRequired(_) => status_value(tr!(language, "Needs restart"), true),
        Anticheat::Unknown => status_value(tr!(language, "Unknown"), true),
    }
}

/// The version, or the status with "repair" when a repair is recommended (the patch is on and Missing or Unrecognized).
pub(super) fn patch_value(home: Option<&Home>, language: Language) -> StatusValue {
    let Some(home) = home else {
        return status_value(tr!(language, "Checking…"), false);
    };
    if home.patch_pack_repair {
        return status_value(tr!(language, "Missing · repair"), true);
    }
    let repair = version::community_patch_repair_recommended(&home.patch, home.patch_enabled);
    match (&home.patch, repair) {
        (PatchStatus::Recognized(v), _) => status_value(language.isolate(v), false),
        (PatchStatus::Missing, true) => status_value(tr!(language, "Missing · repair"), true),
        (PatchStatus::Unrecognized, true) => {
            status_value(tr!(language, "Unrecognized · repair"), true)
        }
        (status, _) => status_value(patch_pill(status, language).0, false),
    }
}

pub(super) fn runtime_value(page: &MainPage, language: Language) -> StatusValue {
    match &page.runtime {
        RuntimeState::Unknown => status_value(tr!(language, "Checking…"), false),
        RuntimeState::Ready => status_value(tr!(language, "Installed"), false),
        RuntimeState::Needed { outdated, .. } if *outdated => {
            status_value(tr!(language, "Outdated"), true)
        }
        RuntimeState::Needed { .. } => status_value(tr!(language, "Missing"), true),
        RuntimeState::Installing { .. } => status_value(tr!(language, "Installing…"), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::test_support::healthy_home;

    #[test]
    fn the_patch_row_shows_the_version_or_the_status_with_repair() {
        let row = |patch: PatchStatus, enabled, language| {
            let mut home = healthy_home();
            home.patch = patch;
            home.patch_enabled = enabled;
            patch_value(Some(&home), language)
        };
        let en = Language::English;
        assert_eq!(
            row(PatchStatus::Recognized("1.0.1".into()), true, en),
            status_value("1.0.1", false)
        );
        // Arabic: the version is one left-to-right run.
        assert_eq!(
            row(
                PatchStatus::Recognized("1.0.1".into()),
                true,
                Language::Arabic
            )
            .value,
            "\u{2066}1.0.1\u{2069}"
        );
        assert_eq!(
            row(PatchStatus::Missing, true, en),
            status_value("Missing · repair", true)
        );
        assert_eq!(
            row(PatchStatus::Unrecognized, true, Language::German),
            status_value("Unbekannt · Reparatur", true)
        );
        // A disabled patch recommends no repair. "could not verify" never does.
        assert_eq!(
            row(PatchStatus::Missing, false, en),
            status_value("Missing", false)
        );
        assert_eq!(
            row(PatchStatus::VerificationUnavailable, true, en),
            status_value("Could not verify", false)
        );
        assert_eq!(patch_value(None, en), status_value("Checking…", false));
    }

    #[test]
    fn anticheat_health_needs_files_launcher_and_service() {
        let check = |mutate: &dyn Fn(&mut Home), service: Option<EacStatus>| {
            let mut home = healthy_home();
            mutate(&mut home);
            let service_ref = service.as_ref();
            let facts = HomeFacts {
                installation: Some(&home),
                eac_service: service_ref,
                ..HomeFacts::default()
            };
            // Copy the result out of the borrowed facts as plain data.
            format!("{:?}", anticheat_health(&facts))
        };
        let keep: &dyn Fn(&mut Home) = &|_| {};
        assert_eq!(check(keep, Some(EacStatus::Installed)), "Ready");
        assert_eq!(check(keep, None), "Checking");
        assert_eq!(check(keep, Some(EacStatus::NotInstalled)), "NotInstalled");
        assert_eq!(
            check(keep, Some(EacStatus::NotInstalledNoSetup)),
            "NotInstalled"
        );
        assert_eq!(check(keep, Some(EacStatus::CheckTimedOut)), "Unknown");
        assert_eq!(check(keep, Some(EacStatus::CheckFailed)), "Unknown");
        assert_eq!(
            check(
                keep,
                Some(EacStatus::RestartRequired {
                    component: "Easy Anti-Cheat".into()
                })
            ),
            "RestartRequired(\"Easy Anti-Cheat\")"
        );
        // The service is fine but the launcher the launch starts is not in the folder: not healthy.
        let no_launcher: &dyn Fn(&mut Home) = &|home| {
            home.eac_launcher.as_mut().unwrap().present = false;
        };
        assert_eq!(
            check(no_launcher, Some(EacStatus::Installed)),
            "LauncherMissing(\"genonline_zerohour_protected.exe\")"
        );
        let no_files: &dyn Fn(&mut Home) = &|home| home.anticheat_available = false;
        assert_eq!(check(no_files, Some(EacStatus::Installed)), "FilesMissing");
        // Both missing: the launcher is named, since a launch would fail on it.
        let neither: &dyn Fn(&mut Home) = &|home| {
            home.anticheat_available = false;
            home.eac_launcher.as_mut().unwrap().present = false;
        };
        assert_eq!(
            check(neither, Some(EacStatus::Installed)),
            "LauncherMissing(\"genonline_zerohour_protected.exe\")"
        );
        // The built-in provider has no service to check, and a game folder not read yet is pending.
        let builtin: &dyn Fn(&mut Home) = &|home| {
            home.anticheat_provider = "goanticheat".into();
            home.eac_launcher = None;
        };
        assert_eq!(check(builtin, None), "Ready");
        let facts = HomeFacts::default();
        assert_eq!(anticheat_health(&facts), Anticheat::Checking);
    }
}
