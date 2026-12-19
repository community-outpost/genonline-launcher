//! What SteamCMD writes while it updates itself, signs in and downloads, read into the signals the
//! launcher shows. The texts are SteamCMD's own, so each one is matched in lower case.

use regex::Regex;
use std::sync::OnceLock;

/// One thing SteamCMD reported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signal {
    /// SteamCMD updates itself before it runs the commands.
    UpdatingTool,
    SigningIn,
    /// No sign-in is remembered for the account, so SteamCMD waits for its password.
    PasswordAsked,
    /// Steam waits for a Steam Guard code from the mail or the Steam app.
    GuardCodeAsked,
    /// Steam waits for the sign-in to be confirmed in the Steam app on the phone.
    ConfirmInSteamApp,
    SignedIn,
    Progress(Progress),
    Installed,
    Failed(Failure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub step: ProgressStep,
    pub done: u64,
    pub total: u64,
}

impl Progress {
    /// The share done, from 0 to 1, or `None` while the total is unknown.
    pub fn fraction(self) -> Option<f32> {
        (self.total > 0).then(|| (self.done as f64 / self.total as f64).clamp(0.0, 1.0) as f32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressStep {
    Preparing,
    Downloading,
    Verifying,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The account does not own the game.
    NotOwned,
    WrongPassword,
    WrongGuardCode,
    /// Steam stopped taking sign-ins from this machine for a while.
    TooManySignIns,
    /// Another sign-in error, with SteamCMD's line.
    SignInFailed(String),
    /// The download stopped, with SteamCMD's line.
    DownloadFailed(String),
}

const PASSWORD_PROMPT: &str = "password:";
const GUARD_PROMPTS: [&str; 2] = ["steam guard code:", "two-factor code:"];
const TOOL_UPDATE_STEPS: [&str; 4] = [
    "checking for available update",
    "downloading update",
    "extracting package",
    "installing update",
];
const STEAM_APP_CONFIRMATION: [&str; 2] = ["steam mobile app", "confirm the login"];
const WRONG_GUARD_CODE: [&str; 2] = ["invalid login auth code", "two-factor code mismatch"];
const NOT_OWNED: [&str; 2] = ["no subscription", "no license"];

/// Splits SteamCMD's output into lines and reads each one. A prompt has no line end, so the
/// unfinished line is read too, once.
#[derive(Debug, Default)]
pub struct OutputReader {
    pending: Vec<u8>,
    /// The signal of the unfinished line, so the line read again when it ends is not reported twice.
    prompt_reported: Option<Signal>,
}

impl OutputReader {
    pub fn read(&mut self, chunk: &[u8]) -> Vec<Signal> {
        self.pending.extend_from_slice(chunk);
        let mut signals = Vec::new();
        while let Some(end) = self.pending.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let reported = self.prompt_reported.take();
            if let Some(signal) = line_signal(&String::from_utf8_lossy(&line))
                && reported.as_ref() != Some(&signal)
            {
                signals.push(signal);
            }
        }
        if self.prompt_reported.is_none()
            && let Some(prompt) = prompt_signal(&String::from_utf8_lossy(&self.pending))
        {
            signals.push(prompt.clone());
            self.prompt_reported = Some(prompt);
        }
        signals
    }
}

fn prompt_signal(text: &str) -> Option<Signal> {
    let text = text.trim().to_lowercase();
    if text.ends_with(PASSWORD_PROMPT) {
        return Some(Signal::PasswordAsked);
    }
    GUARD_PROMPTS
        .iter()
        .any(|prompt| text.ends_with(prompt))
        .then_some(Signal::GuardCodeAsked)
}

fn line_signal(line: &str) -> Option<Signal> {
    let line = line.trim();
    let lower = line.to_lowercase();
    if let Some(prompt) = prompt_signal(&lower) {
        return Some(prompt);
    }
    if let Some(failure) = failure(line, &lower) {
        return Some(Signal::Failed(failure));
    }
    if let Some(progress) = progress(&lower) {
        return Some(Signal::Progress(progress));
    }
    step_signal(&lower)
}

fn step_signal(lower: &str) -> Option<Signal> {
    if contains_any(lower, &TOOL_UPDATE_STEPS) {
        return Some(Signal::UpdatingTool);
    }
    if lower.contains("logging in user") {
        return Some(Signal::SigningIn);
    }
    if contains_any(lower, &STEAM_APP_CONFIRMATION) {
        return Some(Signal::ConfirmInSteamApp);
    }
    if lower.contains("waiting for client config") {
        return Some(Signal::SignedIn);
    }
    (lower.contains("success! app") && lower.contains("fully installed"))
        .then_some(Signal::Installed)
}

fn failure(line: &str, lower: &str) -> Option<Failure> {
    if contains_any(lower, &NOT_OWNED) {
        return Some(Failure::NotOwned);
    }
    if lower.contains("invalid password") {
        return Some(Failure::WrongPassword);
    }
    if contains_any(lower, &WRONG_GUARD_CODE) {
        return Some(Failure::WrongGuardCode);
    }
    if lower.contains("rate limit exceeded") {
        return Some(Failure::TooManySignIns);
    }
    if lower.contains("login failure") || lower.contains("failed to login") {
        return Some(Failure::SignInFailed(line.to_owned()));
    }
    let download_error = lower.starts_with("error!") && lower.contains("app '");
    download_error.then(|| Failure::DownloadFailed(line.to_owned()))
}

fn progress(lower: &str) -> Option<Progress> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"update state \(0x[0-9a-f]+\) ([a-z ]+), progress: [0-9.]+ \((\d+) / (\d+)\)")
            .expect("the progress pattern is valid")
    });
    let captures = pattern.captures(lower)?;
    let step = match captures[1].trim() {
        "downloading" => ProgressStep::Downloading,
        state if state.starts_with("verifying") => ProgressStep::Verifying,
        _ => ProgressStep::Preparing,
    };
    Some(Progress {
        step,
        done: captures[2].parse().ok()?,
        total: captures[3].parse().ok()?,
    })
}

fn contains_any(text: &str, parts: &[&str]) -> bool {
    parts.iter().any(|part| text.contains(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(lines: &[&str]) -> Vec<Signal> {
        let mut reader = OutputReader::default();
        lines
            .iter()
            .flat_map(|line| reader.read(format!("{line}\n").as_bytes()))
            .collect()
    }

    #[test]
    fn a_sign_in_remembered_by_steamcmd_goes_straight_to_the_download() {
        let signals = read_all(&[
            "Logging in using cached credentials.",
            "Logging in user 'player' [U:1:1] to Steam Public...OK",
            "Waiting for client config...OK",
            "Waiting for user info...OK",
            " Update state (0x61) downloading, progress: 0.93 (14955455 / 1609630389)",
            "Success! App '2732960' fully installed.",
        ]);

        assert_eq!(
            signals,
            [
                Signal::SigningIn,
                Signal::SignedIn,
                Signal::Progress(Progress {
                    step: ProgressStep::Downloading,
                    done: 14_955_455,
                    total: 1_609_630_389,
                }),
                Signal::Installed,
            ]
        );
    }

    #[test]
    fn the_password_prompt_without_a_line_end_is_reported_once() {
        let mut reader = OutputReader::default();

        assert_eq!(
            reader.read(b"Cached credentials not found.\npassword: "),
            [Signal::PasswordAsked]
        );
        assert!(reader.read(b"").is_empty());
        assert!(reader.read(b"\n").is_empty());
        assert_eq!(
            reader.read(b"Proceeding with login using username/password.\n"),
            Vec::<Signal>::new()
        );
    }

    #[test]
    fn the_guard_code_prompts_ask_for_a_guard_code() {
        for (what, output) in [
            (
                "the Steam Guard prompt after the mail notice",
                b"This computer has not been authenticated for your account using Steam Guard.\n\
                  Please check your email for the message from Steam, and enter the Steam Guard\n\
                  code from that message.\nSteam Guard code:"
                    .as_slice(),
            ),
            ("the two-factor prompt", b"Two-factor code:"),
        ] {
            assert_eq!(
                OutputReader::default().read(output),
                [Signal::GuardCodeAsked],
                "{what}"
            );
        }
    }

    #[test]
    fn a_line_split_across_chunks_is_read_whole() {
        let mut reader = OutputReader::default();

        assert!(
            reader
                .read(b" Update state (0x5) verifying install, progr")
                .is_empty()
        );
        assert_eq!(
            reader.read(b"ess: 83.93 (2553759845 / 3042652651)\r\n"),
            [Signal::Progress(Progress {
                step: ProgressStep::Verifying,
                done: 2_553_759_845,
                total: 3_042_652_651,
            })]
        );
    }

    #[test]
    fn the_states_before_the_download_are_preparation() {
        let signals = read_all(&[
            " Update state (0x3) reconfiguring, progress: 0.00 (0 / 0)",
            " Update state (0x11) preallocating, progress: 39.47 (1200791586 / 3042652651)",
        ]);

        let steps: Vec<_> = signals
            .iter()
            .map(|signal| match signal {
                Signal::Progress(progress) => (progress.step, progress.fraction().is_some()),
                other => panic!("not progress: {other:?}"),
            })
            .collect();
        assert_eq!(
            steps,
            [
                (ProgressStep::Preparing, false),
                (ProgressStep::Preparing, true)
            ]
        );
    }

    #[test]
    fn an_account_without_the_game_does_not_own_it() {
        let signals = read_all(&["ERROR! Failed to install app '2732960' (No subscription)"]);

        assert_eq!(signals, [Signal::Failed(Failure::NotOwned)]);
    }

    #[test]
    fn sign_in_errors_name_what_went_wrong() {
        let signals = read_all(&[
            "FAILED (Invalid Password)",
            "FAILED (Rate Limit Exceeded)",
            "FAILED (Invalid Login Auth Code)",
            "Login Failure: Account Disabled",
        ]);

        assert_eq!(
            signals,
            [
                Signal::Failed(Failure::WrongPassword),
                Signal::Failed(Failure::TooManySignIns),
                Signal::Failed(Failure::WrongGuardCode),
                Signal::Failed(Failure::SignInFailed(
                    "Login Failure: Account Disabled".to_owned()
                )),
            ]
        );
    }

    #[test]
    fn another_install_error_stops_the_download_with_its_line() {
        let line = "Error! App '2732960' state is 0x202 after update job.";

        assert_eq!(
            read_all(&[line]),
            [Signal::Failed(Failure::DownloadFailed(line.to_owned()))]
        );
    }

    #[test]
    fn the_self_update_of_steamcmd_is_reported() {
        let signals = read_all(&[
            "[  0%] Checking for available updates...",
            "[----] Downloading update (0 of 41,113 KB)...",
            "[----] Extracting package...",
            "[----] Installing update...",
        ]);

        assert_eq!(signals, vec![Signal::UpdatingTool; 4]);
    }

    #[test]
    fn a_confirmation_in_the_steam_app_is_reported() {
        let signals =
            read_all(&["Please confirm the login in the Steam Mobile app on your phone."]);

        assert_eq!(signals, [Signal::ConfirmInSteamApp]);
    }

    #[test]
    fn other_lines_say_nothing() {
        assert!(
            read_all(&[
                "Loading Steam API...OK",
                "Redirecting stderr to 'logs/stderr.txt'"
            ])
            .is_empty()
        );
    }
}
