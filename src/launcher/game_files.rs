//! Options > Troubleshooting > Game files: the INI check of an installed game, its fix and its undo.
//! Zero Hour is checked as Generals Online loads it ([`health`]) and Generals against retail ([`retail`]), because only Zero Hour has the community patch.
//! A folder the player cannot write to is opened first by the elevated helper job that setup runs, so the fix itself never needs administrator rights.

use std::path::{Path, PathBuf};

use crate::{
    game::{
        detect::{self, Game},
        folder_access::{self, Preview, SystemFolderAccess},
        layout,
        paths::AppPaths,
    },
    inicheck::{self, CheckRequest, RetailHealth, health},
    launcher::install,
    ntr,
    platform::log,
    text::i18n::Language,
    tr,
    updater::helper::RunasElevator,
};

/// What the check found in one game folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    Healthy,
    /// Extra or loose files change what the game loads, and moving them aside fixes it.
    Fixable(usize),
    /// A mismatch with nothing the launcher can move aside.
    Unfixable,
    /// A standard game archive itself differs, so the player verifies the game files.
    Changed(String),
    /// The community patch is not installed, so there is no value to compare with.
    PatchMissing,
    /// The reason is for the log only, because it is untranslated.
    Unknown(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    Checking,
    Fixing,
    Undoing,
}

/// One game's row: the last finding, what is running, and the last fix or undo result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub finding: Option<Finding>,
    pub busy: Option<Busy>,
    /// An earlier fix left files that Undo puts back.
    pub can_undo: bool,
    /// The result of the last fix or undo, and whether it failed.
    pub message: Option<(String, bool)>,
}

/// What the row shows, in the player's language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub status: String,
    pub detail: String,
    /// `green`, `tan`, `danger` or `muted`, as the other status rows.
    pub tone: &'static str,
    pub can_fix: bool,
    pub can_undo: bool,
    pub busy: bool,
    pub message: String,
    pub message_error: bool,
}

pub fn view(entry: &Entry, language: Language) -> View {
    let (status, detail, tone) = match (entry.busy, &entry.finding) {
        (Some(Busy::Checking), _) => (
            tr!(language, "Checking\u{2026}"),
            tr!(language, "Reading the INI files the game loads.").to_owned(),
            "muted",
        ),
        (Some(Busy::Fixing), _) => (
            tr!(language, "Fixing\u{2026}"),
            tr!(language, "Moving the extra files aside.").to_owned(),
            "muted",
        ),
        (Some(Busy::Undoing), _) => (
            tr!(language, "Undoing\u{2026}"),
            tr!(language, "Putting the moved files back.").to_owned(),
            "muted",
        ),
        (None, None) => (
            tr!(language, "Not checked"),
            tr!(language, "Check the game files to see whether extra INI files change the game.")
                .to_owned(),
            "muted",
        ),
        (None, Some(Finding::Healthy)) => (
            tr!(language, "Healthy"),
            tr!(language, "The game loads the INI files it should.").to_owned(),
            "green",
        ),
        (None, Some(Finding::Fixable(count))) => (
            tr!(language, "Problems found"),
            ntr!(
                language,
                "{count} extra INI file changes how the game loads. Fix moves it aside, and Undo puts it back.",
                "{count} extra INI files change how the game loads. Fix moves them aside, and Undo puts them back.",
                *count,
                count
            ),
            "tan",
        ),
        (None, Some(Finding::Unfixable)) => (
            tr!(language, "Problems found"),
            tr!(language, "The game loads different INI files than it should, and there is nothing the launcher can move aside.")
                .to_owned(),
            "tan",
        ),
        (None, Some(Finding::Changed(archive))) => (
            tr!(language, "Problems found"),
            tr!(
                language,
                "The game file {archive} was changed. Verify the game files in Steam or the EA app.",
                archive
            ),
            "danger",
        ),
        (None, Some(Finding::PatchMissing)) => (
            tr!(language, "Could not check"),
            tr!(language, "The community patch is not installed yet. Run Repair in Troubleshooting to install it.")
                .to_owned(),
            "tan",
        ),
        (None, Some(Finding::Unknown(_))) => (
            tr!(language, "Could not check"),
            tr!(language, "The game files could not be checked.").to_owned(),
            "tan",
        ),
    };
    let idle = entry.busy.is_none();
    let (message, message_error) = entry.message.clone().unwrap_or_default();
    View {
        status: status.to_owned(),
        detail,
        tone,
        can_fix: idle && matches!(entry.finding, Some(Finding::Fixable(_))),
        can_undo: idle && entry.can_undo,
        busy: !idle,
        message,
        message_error,
    }
}

/// Why a fix or an undo did not run or did not finish.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// The player declined the administrator prompt, so nothing was changed.
    Declined,
    Other(String),
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Failure::Other(reason)
    }
}

/// The line under the row after a fix or an undo, and whether it failed.
pub fn outcome_message(
    busy: Busy,
    result: &Result<usize, Failure>,
    language: Language,
) -> (String, bool) {
    match (busy, result) {
        (_, Err(Failure::Declined)) => (
            tr!(
                language,
                "Administrator permission was declined. Nothing was changed."
            )
            .to_owned(),
            true,
        ),
        (Busy::Undoing, Ok(count)) => (
            ntr!(
                language,
                "{count} file was put back.",
                "{count} files were put back.",
                *count,
                count
            ),
            false,
        ),
        (Busy::Undoing, Err(Failure::Other(detail))) => (
            tr!(
                language,
                "The files could not be put back: {detail}",
                detail
            ),
            true,
        ),
        (_, Ok(0)) => (
            tr!(language, "Nothing needed to be moved.").to_owned(),
            false,
        ),
        (_, Ok(count)) => (
            ntr!(
                language,
                "{count} file was moved aside.",
                "{count} files were moved aside.",
                *count,
                count
            ),
            false,
        ),
        (_, Err(Failure::Other(detail))) => (
            tr!(language, "The files could not be moved: {detail}", detail),
            true,
        ),
    }
}

pub struct Checked {
    pub finding: Finding,
    pub can_undo: bool,
    /// The extra and loose files that change the INI checksum, when the finding is `Fixable`.
    pub files: Vec<PathBuf>,
}

/// Blocks, so run it off the UI thread. `folder` is the retail folder, and the community patch is in the new client's game folder.
pub fn check_with(paths: &AppPaths, game: Game, folder: &Path) -> Checked {
    let mut extra = Vec::new();
    let finding = match game {
        Game::ZeroHour => match health::health_with(&CheckRequest {
            pack_folder: layout::installed_folder(paths, game, folder),
            client_json: Some(paths.client_json()),
            ..health::request(folder)
        }) {
            health::Health::Ok => Finding::Healthy,
            health::Health::Fixable { files } => {
                extra = files;
                Finding::Fixable(extra.len())
            }
            health::Health::Unfixable => Finding::Unfixable,
            health::Health::PatchMissing => Finding::PatchMissing,
            health::Health::Unknown(reason) => Finding::Unknown(reason),
        },
        Game::Generals => {
            match inicheck::retail::check_with(&inicheck::RetailRequest {
                client_json: Some(paths.client_json()),
                ..inicheck::retail::request(folder, inicheck::known_good::Reference::Generals)
            }) {
                RetailHealth::Retail => Finding::Healthy,
                RetailHealth::Movable { files } => {
                    extra = files;
                    Finding::Fixable(extra.len())
                }
                RetailHealth::ArchiveChanged { archive } => Finding::Changed(
                    archive
                        .file_name()
                        .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
                ),
                RetailHealth::Unknown { reason } => Finding::Unknown(reason),
            }
        }
    };
    if let Finding::Unknown(reason) = &finding {
        log::warning(
            "Game files",
            &format!("{game:?} check gave no verdict: {reason}"),
        );
    }
    Checked {
        finding,
        can_undo: health::can_undo(folder),
        files: extra,
    }
}

/// Moves the extra files aside and returns how many moved.
pub fn fix(paths: &AppPaths, game: Game, folder: &Path) -> Result<usize, Failure> {
    make_writable(paths, game, folder)?;
    Ok(match game {
        Game::ZeroHour => health::fix_game_folder(folder),
        Game::Generals => inicheck::retail::fix(folder, inicheck::known_good::Reference::Generals),
    }?
    .len())
}

/// Puts the files of the latest fix back and returns how many came back.
pub fn undo(paths: &AppPaths, game: Game, folder: &Path) -> Result<usize, Failure> {
    make_writable(paths, game, folder)?;
    Ok(health::undo(folder)?.len())
}

/// A folder under Program Files is opened by the helper, which asks for administrator permission once, exactly as setup does.
fn make_writable(paths: &AppPaths, game: Game, folder: &Path) -> Result<(), Failure> {
    let recorded: Vec<_> = detect::machine_game_folders(&detect::MachineRecords)
        .into_iter()
        .filter(|candidate| candidate.game == game)
        .map(|candidate| candidate.path)
        .collect();
    match folder_access::preview(folder, &recorded, &SystemFolderAccess) {
        Preview::Writable => Ok(()),
        Preview::WillGrant => {
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            install::grant_folder_access(&RunasElevator, &exe, paths, game).map_err(|error| {
                match error {
                    install::Elevation::Declined => Failure::Declined,
                    install::Elevation::Failed(reason) => Failure::Other(reason),
                }
            })
        }
        Preview::CannotFix => Err(Failure::Other(
            "the folder is not writable and the launcher cannot open it".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(finding: Option<Finding>, busy: Option<Busy>, can_undo: bool) -> View {
        view(
            &Entry {
                finding,
                busy,
                can_undo,
                message: None,
            },
            Language::English,
        )
    }

    #[test]
    fn nothing_is_offered_before_the_first_check() {
        let v = shown(None, None, false);
        assert_eq!((v.status.as_str(), v.tone), ("Not checked", "muted"));
        assert!(!v.can_fix && !v.can_undo && !v.busy);
    }

    #[test]
    fn fix_shows_only_for_a_fixable_finding() {
        let fixable = shown(Some(Finding::Fixable(2)), None, false);
        assert!(fixable.can_fix && !fixable.can_undo);
        assert_eq!(
            (fixable.status.as_str(), fixable.tone),
            ("Problems found", "tan")
        );
        assert!(
            fixable.detail.starts_with("2 extra INI files"),
            "{}",
            fixable.detail
        );
        assert!(
            shown(Some(Finding::Fixable(1)), None, false)
                .detail
                .starts_with("1 extra INI file ")
        );
        for finding in [
            Finding::Healthy,
            Finding::Unfixable,
            Finding::Changed("INI.big".into()),
            Finding::PatchMissing,
            Finding::Unknown("no".into()),
        ] {
            assert!(!shown(Some(finding), None, false).can_fix);
        }
    }

    #[test]
    fn undo_shows_only_when_a_record_of_moved_files_exists() {
        assert!(shown(Some(Finding::Healthy), None, true).can_undo);
        assert!(!shown(Some(Finding::Healthy), None, false).can_undo);
    }

    #[test]
    fn a_running_job_hides_the_actions_and_says_what_it_does() {
        for (busy, status) in [
            (Busy::Checking, "Checking\u{2026}"),
            (Busy::Fixing, "Fixing\u{2026}"),
            (Busy::Undoing, "Undoing\u{2026}"),
        ] {
            let v = shown(Some(Finding::Fixable(3)), Some(busy), true);
            assert_eq!(v.status, status);
            assert!(v.busy && !v.can_fix && !v.can_undo);
        }
    }

    #[test]
    fn an_unknown_result_never_shows_untranslated_text() {
        let patch = shown(Some(Finding::PatchMissing), None, false);
        assert_eq!(
            patch.detail,
            "The community patch is not installed yet. Run Repair in Troubleshooting to install it."
        );
        let other = shown(Some(Finding::Unknown("raw english".into())), None, false);
        assert_eq!(other.detail, "The game files could not be checked.");
        assert_eq!(other.status, "Could not check");
    }

    #[test]
    fn the_tones_follow_the_finding() {
        let tone = |f| shown(Some(f), None, false).tone;
        assert_eq!(tone(Finding::Healthy), "green");
        assert_eq!(tone(Finding::Changed("x".into())), "danger");
        assert_eq!(tone(Finding::Unknown("x".into())), "tan");
    }

    #[test]
    fn the_result_line_names_what_was_done_or_what_failed() {
        let say = |busy, result: Result<usize, Failure>| {
            outcome_message(busy, &result, Language::English)
        };
        assert_eq!(
            say(Busy::Fixing, Ok(2)),
            ("2 files were moved aside.".to_owned(), false)
        );
        assert_eq!(say(Busy::Fixing, Ok(1)).0, "1 file was moved aside.");
        assert_eq!(say(Busy::Fixing, Ok(0)).0, "Nothing needed to be moved.");
        assert_eq!(say(Busy::Undoing, Ok(3)).0, "3 files were put back.");
        assert_eq!(
            say(Busy::Undoing, Err("in use".to_owned().into())),
            ("The files could not be put back: in use".to_owned(), true)
        );
        assert_eq!(
            say(Busy::Fixing, Err(Failure::Declined)),
            (
                "Administrator permission was declined. Nothing was changed.".to_owned(),
                true
            )
        );
        assert!(say(Busy::Undoing, Err(Failure::Declined)).1);
    }

    #[test]
    fn a_game_folder_without_ini_files_gives_no_verdict() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            check_with(
                &AppPaths::with_data_dir(dir.path()),
                Game::Generals,
                dir.path()
            )
            .finding,
            Finding::Unknown(_)
        ));
    }
}
