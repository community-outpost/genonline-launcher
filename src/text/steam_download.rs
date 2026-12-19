//! The lines of the Steam download dialog of setup, which follow SteamCMD step by step.

use super::labels::format_mb;
use crate::{
    game::steam_download::{Failure, Progress, ProgressStep},
    launcher::app_state::{SteamFailure, SteamStep},
    text::i18n::Language,
    tr,
};

/// The status line and the line under it for `step`. `translation` names the system's binary
/// translation, such as Rosetta 2, and `account` is the Steam account signing in.
pub fn steam_status(
    step: &SteamStep,
    account: &str,
    translation: &str,
    language: Language,
) -> (String, String) {
    let status = match step {
        SteamStep::Account => String::new(),
        SteamStep::GettingSteamCmd => tr!(language, "Downloading SteamCMD…").to_owned(),
        SteamStep::TranslationNeeded => tr!(
            language,
            "SteamCMD needs {translation} to run on this computer. The system asks for an administrator password to install it.",
            translation
        ),
        SteamStep::InstallingTranslation => {
            tr!(language, "Installing {translation}…", translation)
        }
        SteamStep::UpdatingSteamCmd => tr!(language, "Updating SteamCMD…").to_owned(),
        SteamStep::SigningIn => tr!(language, "Signing in to Steam…").to_owned(),
        SteamStep::PasswordAsked => {
            tr!(language, "Enter the Steam password of {account}.", account)
        }
        SteamStep::GuardCodeAsked => tr!(
            language,
            "Enter the Steam Guard code from the Steam email or the Steam app."
        )
        .to_owned(),
        SteamStep::ConfirmInSteamApp => tr!(
            language,
            "Confirm the sign-in in the Steam app on your phone."
        )
        .to_owned(),
        SteamStep::Working(progress) => return working_status(*progress, language),
        SteamStep::Installed => tr!(
            language,
            "The games are downloaded and set up on the Games step."
        )
        .to_owned(),
        SteamStep::Failed(_) => tr!(language, "The Steam download stopped.").to_owned(),
    };
    (status, String::new())
}

fn working_status(progress: Progress, language: Language) -> (String, String) {
    let status = match progress.step {
        ProgressStep::Preparing => tr!(language, "Preparing the download…"),
        ProgressStep::Downloading => tr!(language, "Downloading the games from Steam…"),
        ProgressStep::Verifying => tr!(language, "Verifying the game files…"),
    };
    let detail = if progress.total == 0 {
        String::new()
    } else {
        tr!(
            language,
            "{received} of {total} MB",
            received = format_mb(progress.done, language),
            total = format_mb(progress.total, language)
        )
    };
    (status.to_owned(), detail)
}

/// Why the download stopped, in the player's words.
pub fn steam_failure_text(failure: &SteamFailure, translation: &str, language: Language) -> String {
    match failure {
        SteamFailure::Steam(failure) => steam_refusal_text(failure, language),
        SteamFailure::SteamCmd(error) => tr!(language, "SteamCMD could not run: {error}", error),
        SteamFailure::Translation(error) => tr!(
            language,
            "{translation} could not be installed: {error}",
            translation,
            error
        ),
        SteamFailure::Exited(code) => {
            let code = code.map_or_else(|| "?".to_owned(), |code| code.to_string());
            tr!(
                language,
                "SteamCMD ended without the games (exit code {code}).",
                code
            )
        }
    }
}

fn steam_refusal_text(failure: &Failure, language: Language) -> String {
    match failure {
        Failure::NotOwned => tr!(
            language,
            "This Steam account does not own Command & Conquer: Generals – Zero Hour."
        )
        .to_owned(),
        Failure::WrongPassword => tr!(language, "Steam did not accept the password.").to_owned(),
        Failure::WrongGuardCode => {
            tr!(language, "Steam did not accept the Steam Guard code.").to_owned()
        }
        Failure::TooManySignIns => tr!(
            language,
            "Steam paused sign-ins from this computer after too many tries. Try again later."
        )
        .to_owned(),
        Failure::SignInFailed(line) => tr!(language, "Steam refused the sign-in: {line}", line),
        Failure::DownloadFailed(line) => {
            tr!(language, "SteamCMD stopped the download: {line}", line)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_download_shows_how_much_has_arrived() {
        let step = SteamStep::Working(Progress {
            step: ProgressStep::Downloading,
            done: 512 * 1024 * 1024,
            total: 1024 * 1024 * 1024,
        });

        let (status, detail) = steam_status(&step, "player", "Rosetta 2", Language::English);

        assert_eq!(status, "Downloading the games from Steam…");
        assert_eq!(detail, "512.0 of 1024.0 MB");
    }

    #[test]
    fn the_password_prompt_names_the_account() {
        let (status, _) = steam_status(&SteamStep::PasswordAsked, "player", "", Language::English);

        assert_eq!(status, "Enter the Steam password of player.");
    }

    #[test]
    fn the_translation_prompt_names_the_translation() {
        let (status, _) = steam_status(
            &SteamStep::TranslationNeeded,
            "player",
            "Rosetta 2",
            Language::English,
        );

        assert!(
            status.starts_with("SteamCMD needs Rosetta 2 to run"),
            "{status}"
        );
    }

    #[test]
    fn an_unknown_exit_code_is_shown_as_unknown() {
        let text = steam_failure_text(&SteamFailure::Exited(None), "", Language::English);

        assert_eq!(text, "SteamCMD ended without the games (exit code ?).");
    }
}
