use super::labels::format_mb;
use crate::{
    delivery::DeliveryError, game::launch::LaunchError, text::i18n::Language, tr,
    updater::UpdateError,
};

pub fn launch_error_text(error: &LaunchError, language: Language) -> String {
    match error {
        LaunchError::ExecutableMissing(name) => {
            tr!(language, "{name} was not found in the game folder.", name)
        }
        LaunchError::RestartRequired(component) => tr!(
            language,
            "Windows must restart before {component} protected play is available. Restart Windows, then reopen Generals Online.",
            component
        ),
        LaunchError::Spawn(e) => match spawn_cause(e) {
            SpawnCause::Elevation => tr!(
                language,
                "Windows asks for administrator rights to start the game. Press Repair to remove \"Run as administrator\" from the game files."
            )
            .to_owned(),
            SpawnCause::Antivirus => tr!(
                language,
                "Your antivirus blocked the game. Allow the game folder in your antivirus, then press Repair."
            )
            .to_owned(),
            SpawnCause::Denied => tr!(
                language,
                "Windows denied access to the game file. Your antivirus may be blocking it: allow the game folder, then try again."
            )
            .to_owned(),
            SpawnCause::Missing => {
                tr!(language, "The game file is missing. Press Repair to restore it.").to_owned()
            }
            SpawnCause::Damaged => {
                tr!(language, "The game file is damaged. Press Repair to restore it.").to_owned()
            }
            SpawnCause::Other => format!("{}: {e}", tr!(language, "Failed to launch game")),
        },
    }
}

/// Why Windows refused to start the game, from the error `CreateProcess` gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnCause {
    /// ERROR_ELEVATION_REQUIRED: "Run as administrator" is set on the game file.
    Elevation,
    /// ERROR_VIRUS_INFECTED or ERROR_VIRUS_DELETED.
    Antivirus,
    /// ERROR_ACCESS_DENIED or ERROR_SHARING_VIOLATION, often an antivirus holding the file.
    Denied,
    Missing,
    /// ERROR_BAD_EXE_FORMAT or ERROR_EXE_MARKED_INVALID.
    Damaged,
    Other,
}

pub fn spawn_cause(error: &std::io::Error) -> SpawnCause {
    match error.raw_os_error() {
        Some(740) => SpawnCause::Elevation,
        Some(225 | 226) => SpawnCause::Antivirus,
        Some(5 | 32) => SpawnCause::Denied,
        Some(2 | 3) => SpawnCause::Missing,
        Some(193 | 216) => SpawnCause::Damaged,
        _ => SpawnCause::Other,
    }
}

/// What the home says when the game closed before its window opened, from its exit code.
pub fn closed_early_text(exit: Option<i32>, language: Language) -> String {
    match exit {
        None | Some(0) => tr!(language, "The game closed before its window opened").to_owned(),
        Some(code) if missing_part(code) => tr!(
            language,
            "The game closed before its window opened: a file it needs is missing or damaged ({code}). Press Repair.",
            code = exit_code_text(code)
        ),
        Some(code) => tr!(
            language,
            "The game closed before its window opened (exit code {code}).",
            code = exit_code_text(code)
        ),
    }
}

/// STATUS_DLL_NOT_FOUND, STATUS_INVALID_IMAGE_FORMAT and STATUS_ENTRYPOINT_NOT_FOUND: Windows could
/// not load a file the game needs (a damaged install or a missing runtime).
pub fn missing_part(code: i32) -> bool {
    matches!(code as u32, 0xC000_0135 | 0xC000_007B | 0xC000_0139)
}

/// Windows status codes read as hex (0xC0000005), small exit codes as numbers.
fn exit_code_text(code: i32) -> String {
    if code < 0 {
        format!("0x{:08X}", code as u32)
    } else {
        code.to_string()
    }
}

pub fn update_error_text(error: &UpdateError, language: Language) -> String {
    match error {
        UpdateError::ManifestUnavailable(_) | UpdateError::InvalidManifest(_) => tr!(
            language,
            "The update service is unavailable. Try again later."
        )
        .to_owned(),
        UpdateError::Download(_) => tr!(
            language,
            "The update could not be downloaded. Check your connection and try again."
        )
        .to_owned(),
        UpdateError::Verification(_) => tr!(
            language,
            "The download was damaged (size or checksum mismatch). Try again."
        )
        .to_owned(),
        UpdateError::UnsafeArchive(_) | UpdateError::UnsafePath(_) => tr!(
            language,
            "The update was rejected because it would write outside the game folders."
        )
        .to_owned(),
        UpdateError::GameRunning => tr!(language, "Close Zero Hour before updating.").to_owned(),
        UpdateError::UacCancelled => tr!(
            language,
            "Administrator permission was declined. The update was not installed."
        )
        .to_owned(),
        UpdateError::Busy => tr!(language, "Another update is being installed.").to_owned(),
        UpdateError::Cancelled => tr!(language, "Cancelled.").to_owned(),
        UpdateError::NotEnoughSpace {
            volume,
            needed,
            free,
        } => tr!(
            language,
            "Not enough free space on {drive}: {needed} MB needed, {free} MB free.",
            // The message adds its own colon, so trailing separators are trimmed from the drive.
            drive = volume.trim_end_matches(['\\', '/', ':']),
            needed = format_mb(*needed, language),
            free = format_mb(*free, language)
        ),
        UpdateError::DiskFull(_) => disk_full_text(language).to_owned(),
        UpdateError::NoGameFolder => tr!(
            language,
            "The Zero Hour folder is not known. Choose it in Options and try again."
        )
        .to_owned(),
        other => format!(
            "{}: {other}",
            tr!(language, "The update could not be installed")
        ),
    }
}

/// An invalid v2 check answer blocks Play until a Retry verifies it.
pub fn update_unverified_text(language: Language) -> String {
    tr!(
        language,
        "The update could not be verified. Retry, or try again later."
    )
    .to_owned()
}

/// The reason an install of the new client failed, in the player's language.
pub fn delivery_error_text(error: &DeliveryError, language: Language) -> String {
    match error {
        DeliveryError::NotEnoughSpace {
            volume,
            needed,
            free,
        } => update_error_text(
            &UpdateError::NotEnoughSpace {
                volume: volume.clone(),
                needed: *needed,
                free: *free,
            },
            language,
        ),
        DeliveryError::DiskFull(_) => disk_full_text(language).to_owned(),
        DeliveryError::Expired => tr!(
            language,
            "The update information is out of date. Try again later."
        )
        .to_owned(),
        DeliveryError::Unsupported(_) | DeliveryError::LauncherTooOld(_) => {
            tr!(language, "A newer launcher is needed").to_owned()
        }
        other => other.to_string(),
    }
}

pub(super) fn disk_full_text(language: Language) -> &'static str {
    tr!(
        language,
        "The disk is full. Free up some space and try again."
    )
}

/// The helper message is English, so only the summary prefix is localised.
pub fn helper_failure_text(message: &str, language: Language) -> String {
    format!(
        "{}: {message}",
        tr!(language, "The update could not be installed")
    )
}

pub fn repair_unavailable_text(language: Language) -> &'static str {
    tr!(
        language,
        "Repair is not available while the game runs or an update is being installed."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::runtime_error_text;

    #[test]
    fn launch_errors_are_readable() {
        let missing = launch_error_text(
            &LaunchError::ExecutableMissing("a.exe".into()),
            Language::English,
        );
        assert!(missing.starts_with("a.exe was not found"));
        let de = launch_error_text(
            &LaunchError::RestartRequired("EAC".into()),
            Language::German,
        );
        assert!(de.contains("neu gestartet"));
        let spawn = launch_error_text(
            &LaunchError::Spawn(std::io::Error::other("denied")),
            Language::English,
        );
        assert_eq!(spawn, "Failed to launch game: denied");
    }

    #[test]
    fn a_refused_start_names_its_cause() {
        let text = |code: i32| {
            launch_error_text(
                &LaunchError::Spawn(std::io::Error::from_raw_os_error(code)),
                Language::English,
            )
        };
        assert!(text(740).contains("administrator"));
        assert!(text(225).contains("antivirus"));
        assert!(text(5).contains("denied access"));
        assert!(text(2).contains("missing"));
        assert!(text(193).contains("damaged"));
        assert!(text(1).starts_with("Failed to launch game: "));
        assert!(
            launch_error_text(
                &LaunchError::Spawn(std::io::Error::from_raw_os_error(740)),
                Language::German
            )
            .contains("Administrator")
        );
    }

    #[test]
    fn an_early_close_says_its_exit_code() {
        let text = |exit| closed_early_text(exit, Language::English);
        assert_eq!(text(None), "The game closed before its window opened");
        assert_eq!(text(Some(0)), text(None));
        assert!(text(Some(0xC000_0135_u32 as i32)).contains("missing or damaged (0xC0000135)"));
        assert!(text(Some(0xC000_0005_u32 as i32)).ends_with("(exit code 0xC0000005)."));
        assert!(text(Some(3)).ends_with("(exit code 3)."));
    }

    #[test]
    fn update_errors_read_as_sentences() {
        assert!(
            update_error_text(&UpdateError::UacCancelled, Language::English).contains("declined")
        );
        assert!(
            update_error_text(&UpdateError::Verification("x".into()), Language::German)
                .contains("beschädigt")
        );
        assert_eq!(format_mb(1_572_864, Language::German), "1,5");
    }

    #[test]
    fn a_short_or_full_disk_reads_as_such() {
        const MIB: u64 = 1024 * 1024;
        let short = UpdateError::NotEnoughSpace {
            volume: "D:".into(),
            needed: 600 * MIB,
            free: 512 * MIB,
        };
        assert_eq!(
            update_error_text(&short, Language::English),
            "Not enough free space on D: 600.0 MB needed, 512.0 MB free."
        );
        let full = UpdateError::DiskFull("os error 112".into());
        assert_eq!(
            update_error_text(&full, Language::English),
            "The disk is full. Free up some space and try again."
        );
        assert_eq!(
            runtime_error_text(&full, Language::English),
            "The disk is full. Free up some space and try again."
        );
        // Never the "unsafe archive" sentence.
        assert!(!update_error_text(&full, Language::English).contains("outside"));
    }
}
