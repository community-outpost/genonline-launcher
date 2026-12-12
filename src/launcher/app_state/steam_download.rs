//! The Steam download of the setup's Games step: the steps its dialog shows, from the account
//! name to the downloaded games.

use crate::game::steam_download::{Failure, Progress, ProgressStep, RunEnd, Signal};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SteamStep {
    /// The dialog asks for the account name.
    Account,
    GettingSteamCmd,
    /// SteamCMD runs only after the binary translation of the system is installed.
    TranslationNeeded,
    InstallingTranslation,
    UpdatingSteamCmd,
    SigningIn,
    PasswordAsked,
    GuardCodeAsked,
    ConfirmInSteamApp,
    Working(Progress),
    Installed,
    Failed(SteamFailure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SteamFailure {
    /// Steam refused the sign-in or the download.
    Steam(Failure),
    /// SteamCMD could not be downloaded, unpacked or started.
    SteamCmd(String),
    Translation(String),
    /// SteamCMD ended without the game, with its exit code.
    Exited(Option<i32>),
}

/// One download of both games into `folder`, which becomes the Zero Hour folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteamDownload {
    pub folder: PathBuf,
    pub account: String,
    pub step: SteamStep,
}

impl SteamDownload {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            account: String::new(),
            step: SteamStep::Account,
        }
    }

    /// Starts with the account name typed in. An empty name starts nothing.
    pub fn start(&mut self, account: &str) -> bool {
        let account = account.trim();
        if account.is_empty() || self.is_running() {
            return false;
        }
        self.account = account.to_owned();
        self.step = SteamStep::GettingSteamCmd;
        true
    }

    /// SteamCMD starts, and checks for its own update first.
    pub fn launched(&mut self) {
        self.step = SteamStep::UpdatingSteamCmd;
    }

    /// SteamCMD or the translation works now, so the dialog cannot close, only cancel.
    pub fn is_running(&self) -> bool {
        !matches!(
            self.step,
            SteamStep::Account
                | SteamStep::TranslationNeeded
                | SteamStep::Installed
                | SteamStep::Failed(_)
        )
    }

    /// SteamCMD waits for the player's password or Steam Guard code.
    pub fn awaits_answer(&self) -> bool {
        matches!(
            self.step,
            SteamStep::PasswordAsked | SteamStep::GuardCodeAsked
        )
    }

    /// The answer went to SteamCMD, which signs in with it.
    pub fn answered(&mut self) {
        if self.awaits_answer() {
            self.step = SteamStep::SigningIn;
        }
    }

    pub fn apply(&mut self, signal: &Signal) {
        self.step = match signal {
            Signal::UpdatingTool => SteamStep::UpdatingSteamCmd,
            Signal::SigningIn => SteamStep::SigningIn,
            Signal::PasswordAsked => SteamStep::PasswordAsked,
            Signal::GuardCodeAsked => SteamStep::GuardCodeAsked,
            Signal::ConfirmInSteamApp => SteamStep::ConfirmInSteamApp,
            Signal::SignedIn => SteamStep::Working(Progress {
                step: ProgressStep::Preparing,
                done: 0,
                total: 0,
            }),
            Signal::Progress(progress) => SteamStep::Working(*progress),
            Signal::Installed => SteamStep::Installed,
            Signal::Failed(failure) => SteamStep::Failed(SteamFailure::Steam(failure.clone())),
        };
    }

    /// How SteamCMD ended; `true` when the games are downloaded. A Cancel goes back to the
    /// account name.
    pub fn finish(&mut self, end: RunEnd) -> bool {
        self.step = match end {
            RunEnd::Installed => SteamStep::Installed,
            RunEnd::Failed(failure) => SteamStep::Failed(SteamFailure::Steam(failure)),
            RunEnd::Cancelled => SteamStep::Account,
            RunEnd::Exited(code) => SteamStep::Failed(SteamFailure::Exited(code)),
            RunEnd::NotStarted(error) => {
                SteamStep::Failed(SteamFailure::SteamCmd(error.to_string()))
            }
        };
        self.step == SteamStep::Installed
    }

    /// A Cancel before SteamCMD starts goes back to the account name at once. A running SteamCMD
    /// is stopped first, and its end ([`Self::finish`]) goes back.
    pub fn cancelled(&mut self) {
        if matches!(
            self.step,
            SteamStep::GettingSteamCmd | SteamStep::InstallingTranslation
        ) {
            self.step = SteamStep::Account;
        }
    }

    pub fn fail(&mut self, failure: SteamFailure) {
        self.step = SteamStep::Failed(failure);
    }

    /// The account name again, after a failure or a declined translation.
    pub fn retry(&mut self) {
        if !self.is_running() {
            self.step = SteamStep::Account;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn download() -> SteamDownload {
        SteamDownload::new(PathBuf::from(
            "/games/Command & Conquer Generals - Zero Hour",
        ))
    }

    #[test]
    fn an_account_name_starts_the_download_and_an_empty_one_does_not() {
        let mut steam = download();

        assert!(!steam.start("   "));
        assert_eq!(steam.step, SteamStep::Account);
        assert!(steam.start("  player "));
        assert_eq!(steam.account, "player");
        assert!(steam.is_running());
        assert!(
            !steam.start("other"),
            "a running download is not started again"
        );
    }

    #[test]
    fn a_password_prompt_waits_for_the_answer_and_then_signs_in() {
        let mut steam = download();
        steam.start("player");

        steam.apply(&Signal::PasswordAsked);
        assert!(steam.awaits_answer());
        steam.answered();

        assert_eq!(steam.step, SteamStep::SigningIn);
        assert!(!steam.awaits_answer());
    }

    #[test]
    fn signing_in_turns_into_the_download_progress() {
        let mut steam = download();
        steam.start("player");
        let progress = Progress {
            step: ProgressStep::Downloading,
            done: 5,
            total: 10,
        };

        steam.apply(&Signal::SignedIn);
        steam.apply(&Signal::Progress(progress));

        assert_eq!(steam.step, SteamStep::Working(progress));
    }

    #[test]
    fn the_end_decides_whether_the_games_are_downloaded() {
        let mut steam = download();
        steam.start("player");
        assert!(steam.finish(RunEnd::Installed));

        steam.retry();
        steam.start("player");
        assert!(!steam.finish(RunEnd::Exited(Some(8))));
        assert_eq!(steam.step, SteamStep::Failed(SteamFailure::Exited(Some(8))));
    }

    #[test]
    fn a_cancel_goes_back_to_the_account_name() {
        let mut steam = download();
        steam.start("player");

        assert!(!steam.finish(RunEnd::Cancelled));

        assert_eq!(steam.step, SteamStep::Account);
        assert_eq!(steam.account, "player");
    }

    #[test]
    fn a_cancel_before_steamcmd_runs_goes_back_at_once_and_a_running_one_waits_for_its_end() {
        let mut steam = download();
        steam.start("player");

        steam.cancelled();
        assert_eq!(steam.step, SteamStep::Account);

        steam.start("player");
        steam.launched();
        steam.cancelled();
        assert_eq!(steam.step, SteamStep::UpdatingSteamCmd);
    }

    #[test]
    fn a_refused_sign_in_is_a_steam_failure() {
        let mut steam = download();
        steam.start("player");

        steam.apply(&Signal::Failed(Failure::WrongPassword));

        assert_eq!(
            steam.step,
            SteamStep::Failed(SteamFailure::Steam(Failure::WrongPassword))
        );
        assert!(!steam.is_running());
    }
}
