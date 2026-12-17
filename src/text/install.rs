use crate::{
    launcher::app_state::{AntiCheat, CommonFixes, Game, ReadyItem, ReadyStep},
    launcher::install::{Detail, Finished, LineState},
    text::{i18n::Language, labels::format_mb},
    tr,
};

pub fn ready_line(
    step: ReadyStep,
    folder: Option<&std::path::Path>,
    language: Language,
) -> (String, String, String) {
    let (name, note) = match step.item {
        ReadyItem::Runtime => (tr!(language, "Visual C++ runtime"), String::new()),
        ReadyItem::EasyAntiCheat => (
            "Easy Anti-Cheat",
            tr!(language, "Installs a small Windows service.").to_owned(),
        ),
        ReadyItem::Launcher => (tr!(language, "Generals Online launcher"), String::new()),
        ReadyItem::OldLauncher => (tr!(language, "Remove the old launcher"), String::new()),
        // The note comes from what setup found (`common_fixes_note`).
        ReadyItem::CommonFixes => (tr!(language, "Fix common problems"), String::new()),
        ReadyItem::Firewall => (
            "Windows Firewall",
            tr!(language, "Lets the game accept connections without asking.").to_owned(),
        ),
        ReadyItem::Game(game) => (
            match game {
                Game::ZeroHour => tr!(language, "Generals Online for Zero Hour"),
                Game::Generals => tr!(language, "Generals Online for Generals"),
            },
            folder
                .map(|folder| language.isolate(&folder.display().to_string()).into_owned())
                .unwrap_or_default(),
        ),
    };
    let status = if step.done {
        tr!(language, "Already installed").to_owned()
    } else {
        String::new()
    };
    (name.to_owned(), note, status)
}

/// The status at the end of an Installing line. `already` is a line that was done before setup.
pub fn install_status(state: LineState, already: bool, language: Language) -> String {
    match state {
        LineState::Waiting => String::new(),
        LineState::Working => tr!(language, "Installing…").to_owned(),
        LineState::Done if already => tr!(language, "Already installed").to_owned(),
        LineState::Done => tr!(language, "Done").to_owned(),
        LineState::Failed => tr!(language, "Failed").to_owned(),
        LineState::Later => tr!(language, "Continues in the launcher").to_owned(),
        LineState::Skipped => tr!(language, "Skipped").to_owned(),
    }
}

/// The note under "Fix common problems" lists the INI files moved aside, Generals first.
pub fn common_fixes_note(fixes: &CommonFixes, language: Language) -> String {
    let mut parts: Vec<String> = Vec::new();
    for fix in fixes.ini.iter().filter(|fix| fix.blocked) {
        parts.push(
            match fix.game {
                Game::ZeroHour => tr!(language, "Zero Hour folder is protected: INI fix skipped"),
                Game::Generals => tr!(language, "Generals folder is protected: INI fix skipped"),
            }
            .to_owned(),
        );
    }
    let moved: Vec<&std::path::PathBuf> = fixes
        .ini
        .iter()
        .filter(|fix| !fix.blocked)
        .flat_map(|fix| &fix.files)
        .collect();
    if !moved.is_empty() {
        const SHOWN: usize = 2;
        let mut names: Vec<String> = moved
            .iter()
            .take(SHOWN)
            .filter_map(|file| file.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        if moved.len() > SHOWN {
            names.push("…".to_owned());
        }
        let files = language.isolate(&names.join(", ")).into_owned();
        parts.push(tr!(language, "Moves aside: {files}", files));
    }
    if !fixes.write_access.is_empty() {
        if fixes.access_folders.is_empty() {
            parts.push(tr!(language, "Game folder access").to_owned());
        } else {
            // Every folder the helper opens, as setup's preview of its rules expects (B2).
            let folders: Vec<String> = fixes
                .access_folders
                .iter()
                .map(|folder| folder.display().to_string())
                .collect();
            let folders = language.isolate(&folders.join("; ")).into_owned();
            parts.push(tr!(language, "Game folder access: {folders}", folders));
        }
    }
    parts.join(" · ")
}

/// The information line for changed retail archives, with the archives named by file name.
/// They cannot be moved aside, so the player verifies the game files instead.
pub fn changed_archives_line(
    archives: &[std::path::PathBuf],
    language: Language,
) -> Option<(String, String)> {
    if archives.is_empty() {
        return None;
    }
    let names: Vec<String> = archives
        .iter()
        .filter_map(|archive| archive.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    let files = language.isolate(&names.join(", ")).into_owned();
    Some((
        tr!(language, "Changed game files: {files}", files),
        tr!(
            language,
            "Setup can't fix these. Verify the game files in Steam or the EA app."
        )
        .to_owned(),
    ))
}

pub fn finished_lead(start_menu_shortcut: bool, language: Language) -> &'static str {
    if start_menu_shortcut {
        tr!(language, "Generals Online is in your Start menu.")
    } else {
        tr!(
            language,
            "Setup is complete. The launcher installs the game files when you open it."
        )
    }
}

/// The Finished summary chips: the games set up, Generals first, then the anti-cheat if any.
pub fn finished_chips(finished: &Finished, _language: Language) -> Vec<String> {
    let mut chips: Vec<String> = finished
        .games
        .iter()
        .map(|game| match game {
            Game::Generals => "Generals",
            Game::ZeroHour => "Zero Hour",
        })
        .map(str::to_owned)
        .collect();
    // An upgrade from a launcher that recorded no choice has none yet.
    if let Some(anticheat) = finished.anticheat {
        chips.push(
            match anticheat {
                AntiCheat::Easy => "Easy Anti-Cheat",
                AntiCheat::GeneralsOnline => "Generals Online Anti-Cheat",
            }
            .to_owned(),
        );
    }
    chips
}

/// The notes of the Finished screen for the lines that failed without failing setup, each with the way to install it later.
pub fn finished_notes(finished: &Finished, language: Language) -> Vec<String> {
    let mut notes = Vec::new();
    if finished.eac_failed {
        notes.push(
            tr!(
                language,
                "Easy Anti-Cheat could not be installed. Install it from Options, under Anti-cheat service. Until then the game starts without it."
            )
            .to_owned(),
        );
    }
    if finished.runtime_failed {
        notes.push(
            tr!(
                language,
                "The Visual C++ runtime could not be installed. The launcher offers to install it before you play."
            )
            .to_owned(),
        );
    }
    notes
}

/// The one line under the item that is being installed, which says what is happening now.
pub fn install_detail(detail: Detail, language: Language) -> String {
    let game_name = |game| match game {
        Game::Generals => "Generals",
        Game::ZeroHour => "Zero Hour",
    };
    match detail {
        Detail::Downloading {
            received,
            total,
            speed,
        } => {
            let (done, size) = (format_mb(received, language), format_mb(total, language));
            if speed == 0 {
                tr!(language, "Downloading {done} of {size} MB…", done, size)
            } else {
                let speed = format_mb(speed, language);
                tr!(
                    language,
                    "Downloading {done} of {size} MB at {speed} MB/s…",
                    done,
                    size,
                    speed
                )
            }
        }
        Detail::Verifying => tr!(language, "Verifying and unpacking the download…").to_owned(),
        Detail::RunningInstaller => tr!(language, "Running the Microsoft installer…").to_owned(),
        Detail::InstallingService => {
            tr!(language, "Installing the Easy Anti-Cheat service…").to_owned()
        }
        Detail::RemovingOldLauncher => {
            tr!(language, "Removing the old launcher's files for all users…").to_owned()
        }
        Detail::OpeningFolder(game) => {
            let game = language.isolate(game_name(game)).into_owned();
            tr!(
                language,
                "Opening the {game} folder for your account…",
                game
            )
        }
        Detail::MovingIni(game) => {
            let game = language.isolate(game_name(game)).into_owned();
            tr!(
                language,
                "Moving mismatched INI files aside in the {game} folder…",
                game
            )
        }
        Detail::CopyingLauncher => tr!(language, "Copying the launcher to its folder…").to_owned(),
        Detail::Registering => {
            tr!(language, "Registering the launcher in Apps & features…").to_owned()
        }
        Detail::CreatingShortcuts => tr!(language, "Creating shortcuts…").to_owned(),
        Detail::SavingSettings => tr!(language, "Saving your settings…").to_owned(),
        Detail::AllowingFirewall => {
            tr!(language, "Adding the game to Windows Firewall…").to_owned()
        }
    }
}

/// What to do next when `item` failed and stopped setup, as the second line of the failure. `None` is a failure that no line caused.
pub fn install_next_action(item: Option<ReadyItem>, language: Language) -> String {
    match item {
        Some(ReadyItem::CommonFixes) => tr!(
            language,
            "Close programs that use the game folder, then select Try again."
        ),
        Some(ReadyItem::OldLauncher) => {
            tr!(language, "Close the old launcher, then select Try again.")
        }
        _ => tr!(
            language,
            "Select Try again. If it keeps failing, restart Windows and run setup again."
        ),
    }
    .to_owned()
}

pub fn install_failure(item: &str, message: &str, language: Language) -> String {
    let item = language.isolate(item).into_owned();
    let message = language.isolate(message).into_owned();
    tr!(
        language,
        "{item} could not be installed: {message}",
        item,
        message
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_lines_name_each_step_and_its_status() {
        let line = |item, done, folder: Option<&str>, language| {
            ready_line(
                ReadyStep {
                    item,
                    admin: false,
                    done,
                },
                folder.map(std::path::Path::new),
                language,
            )
        };
        let en = Language::English;
        assert_eq!(
            line(ReadyItem::Runtime, true, None, en),
            (
                "Visual C++ runtime".into(),
                String::new(),
                "Already installed".into()
            )
        );
        assert_eq!(line(ReadyItem::Runtime, false, None, en).2, "");
        // An upgrade from the Inno install removes its all-users pieces.
        assert_eq!(
            line(ReadyItem::OldLauncher, false, None, en),
            (
                "Remove the old launcher".into(),
                String::new(),
                String::new()
            )
        );
        assert_eq!(
            line(ReadyItem::EasyAntiCheat, false, None, en),
            (
                "Easy Anti-Cheat".into(),
                "Installs a small Windows service.".into(),
                String::new()
            )
        );
        assert_eq!(
            line(ReadyItem::Launcher, false, None, en).0,
            "Generals Online launcher"
        );
        assert_eq!(
            line(
                ReadyItem::Game(Game::ZeroHour),
                false,
                Some(r"C:\Games\ZH"),
                en
            ),
            (
                "Generals Online for Zero Hour".into(),
                r"C:\Games\ZH".into(),
                String::new()
            )
        );
        assert_eq!(
            line(ReadyItem::Game(Game::Generals), false, None, en).0,
            "Generals Online for Generals"
        );
        let de = line(ReadyItem::Runtime, true, None, Language::German);
        assert_ne!(de.2, "Already installed");
        assert!(!de.2.is_empty());
    }

    /// The Fix common problems note, translated.
    #[test]
    fn the_common_fixes_line_names_what_setup_fixes() {
        let en = Language::English;
        let step = ReadyStep {
            item: ReadyItem::CommonFixes,
            admin: true,
            done: false,
        };
        assert_eq!(
            ready_line(step, None, en),
            ("Fix common problems".into(), String::new(), String::new())
        );
        let files = |names: &[&str]| {
            names
                .iter()
                .map(|n| std::path::Path::new(r"C:\Games\ZH").join(n))
                .collect::<Vec<_>>()
        };
        let ini_fix = |game, names: &[&str], blocked| crate::launcher::app_state::IniFix {
            game,
            files: files(names),
            blocked,
        };
        let both = CommonFixes {
            write_access: vec![Game::ZeroHour],
            access_folders: vec![r"C:\Games\ZH".into(), r"D:\Old\ZH".into()],
            ini: vec![ini_fix(
                Game::ZeroHour,
                &["990_Decals.big", "!Early.big", "Armor.ini"],
                false,
            )],
            ..CommonFixes::default()
        };
        assert_eq!(
            common_fixes_note(&both, en),
            r"Moves aside: 990_Decals.big, !Early.big, … · Game folder access: C:\Games\ZH; D:\Old\ZH"
        );
        let access = CommonFixes {
            write_access: vec![Game::Generals],
            ..CommonFixes::default()
        };
        assert_eq!(common_fixes_note(&access, en), "Game folder access");
        let ini = CommonFixes {
            ini: vec![ini_fix(Game::ZeroHour, &["990_Decals.big"], false)],
            ..CommonFixes::default()
        };
        assert_eq!(common_fixes_note(&ini, en), "Moves aside: 990_Decals.big");
        let blocked = CommonFixes {
            ini: vec![ini_fix(Game::ZeroHour, &["990_Decals.big"], true)],
            ..CommonFixes::default()
        };
        assert_eq!(
            common_fixes_note(&blocked, en),
            "Zero Hour folder is protected: INI fix skipped"
        );
        // Both games list the Generals files first.
        let two = CommonFixes {
            ini: vec![
                ini_fix(Game::Generals, &["!Mod.big"], false),
                ini_fix(Game::ZeroHour, &["990_Decals.big"], false),
            ],
            ..CommonFixes::default()
        };
        assert_eq!(
            common_fixes_note(&two, en),
            "Moves aside: !Mod.big, 990_Decals.big"
        );
        let generals_blocked = CommonFixes {
            ini: vec![
                ini_fix(Game::Generals, &["!Mod.big"], true),
                ini_fix(Game::ZeroHour, &["990_Decals.big"], false),
            ],
            ..CommonFixes::default()
        };
        assert_eq!(
            common_fixes_note(&generals_blocked, en),
            "Generals folder is protected: INI fix skipped · Moves aside: 990_Decals.big"
        );
        assert_eq!(install_status(LineState::Skipped, false, en), "Skipped");
        for language in [Language::German, Language::Russian, Language::Arabic] {
            assert_ne!(ready_line(step, None, language).0, "Fix common problems");
            assert_ne!(common_fixes_note(&access, language), "Game folder access");
            assert_ne!(
                common_fixes_note(&blocked, language),
                "Zero Hour folder is protected: INI fix skipped"
            );
            assert!(common_fixes_note(&ini, language).contains("990_Decals.big"));
            assert!(
                !common_fixes_note(&generals_blocked, language)
                    .contains("Generals folder is protected")
            );
            assert_ne!(
                install_status(LineState::Skipped, false, language),
                "Skipped"
            );
        }
    }

    /// A changed retail archive is an information line on Ready, named by file name.
    #[test]
    fn the_changed_archive_line_names_the_archives() {
        let en = Language::English;
        assert_eq!(changed_archives_line(&[], en), None);
        let archives = [
            std::path::PathBuf::from(r"C:\Games\Generals\INI.big"),
            std::path::PathBuf::from(r"C:\Games\ZH\INIZH.big"),
        ];
        assert_eq!(
            changed_archives_line(&archives[1..], en),
            Some((
                "Changed game files: INIZH.big".to_owned(),
                "Setup can't fix these. Verify the game files in Steam or the EA app.".to_owned()
            ))
        );
        assert_eq!(
            changed_archives_line(&archives, en).unwrap().0,
            "Changed game files: INI.big, INIZH.big"
        );
        for language in [Language::German, Language::Russian, Language::Arabic] {
            let (name, note) = changed_archives_line(&archives[1..], language).unwrap();
            assert!(name.contains("INIZH.big"), "{name}");
            assert!(!name.contains("Changed game files"), "{name}");
            assert!(!note.contains("Setup can't fix these"), "{note}");
        }
    }

    /// A last line that failed is named on Finished with the way to install it later, in every language.
    #[test]
    fn finished_notes_name_what_failed_and_where_to_install_it_later() {
        let finished = |runtime_failed, eac_failed| Finished {
            start_game: Game::ZeroHour,
            start_menu_shortcut: true,
            games: vec![Game::ZeroHour],
            anticheat: Some(AntiCheat::Easy),
            restart_required: false,
            zero_hour: None,
            ini_fix_failed: false,
            runtime_failed,
            eac_failed,
        };
        let en = Language::English;
        assert!(finished_notes(&finished(false, false), en).is_empty());
        let eac = finished_notes(&finished(false, true), en);
        assert_eq!(eac.len(), 1);
        assert!(eac[0].contains("Anti-cheat service"), "{eac:?}");
        let runtime = finished_notes(&finished(true, false), en);
        assert_eq!(runtime.len(), 1);
        assert!(runtime[0].contains("before you play"), "{runtime:?}");
        assert_eq!(
            finished_notes(&finished(true, true), en),
            [eac[0].clone(), runtime[0].clone()]
        );
        for language in [Language::German, Language::Russian, Language::Arabic] {
            for (note, english) in [
                (
                    &finished_notes(&finished(false, true), language)[0],
                    &eac[0],
                ),
                (
                    &finished_notes(&finished(true, false), language)[0],
                    &runtime[0],
                ),
            ] {
                assert_ne!(note, english);
            }
        }
    }

    #[test]
    fn the_detail_line_says_what_is_happening_in_every_language() {
        let downloading = |speed| Detail::Downloading {
            received: 12 * 1024 * 1024 + 512 * 1024,
            total: 25 * 1024 * 1024,
            speed,
        };
        let en = Language::English;
        assert_eq!(
            install_detail(downloading(0), en),
            "Downloading 12.5 of 25.0 MB…"
        );
        assert_eq!(
            install_detail(downloading(3 * 1024 * 1024), en),
            "Downloading 12.5 of 25.0 MB at 3.0 MB/s…"
        );
        assert_eq!(
            install_detail(Detail::OpeningFolder(Game::ZeroHour), en),
            "Opening the Zero Hour folder for your account…"
        );
        assert_eq!(
            install_detail(Detail::MovingIni(Game::Generals), en),
            "Moving mismatched INI files aside in the Generals folder…"
        );
        assert!(install_detail(downloading(0), Language::German).contains("12,5"));
        let all = [
            downloading(0),
            downloading(2_000_000),
            Detail::Verifying,
            Detail::RunningInstaller,
            Detail::InstallingService,
            Detail::RemovingOldLauncher,
            Detail::OpeningFolder(Game::Generals),
            Detail::MovingIni(Game::ZeroHour),
            Detail::CopyingLauncher,
            Detail::Registering,
            Detail::CreatingShortcuts,
            Detail::SavingSettings,
        ];
        for detail in all {
            let english = install_detail(detail, en);
            assert!(!english.is_empty() && !english.contains('{'), "{english}");
            for language in [Language::German, Language::Russian, Language::Arabic] {
                let text = install_detail(detail, language);
                assert!(!text.contains('{'), "{text}");
                assert_ne!(text, english, "{detail:?} {language:?}");
            }
        }
    }

    #[test]
    fn a_failed_step_names_the_next_action() {
        let en = Language::English;
        let next = |item| install_next_action(item, en);
        assert!(next(Some(ReadyItem::CommonFixes)).contains("game folder"));
        assert!(next(Some(ReadyItem::OldLauncher)).contains("old launcher"));
        assert!(next(Some(ReadyItem::Launcher)).contains("Try again"));
        assert_eq!(next(None), next(Some(ReadyItem::Launcher)));
        for language in [Language::German, Language::Russian, Language::Arabic] {
            for item in [
                Some(ReadyItem::CommonFixes),
                Some(ReadyItem::OldLauncher),
                None,
            ] {
                assert_ne!(install_next_action(item, language), next(item));
            }
        }
    }

    #[test]
    fn every_line_state_has_its_status_text() {
        let en = Language::English;
        assert_eq!(install_status(LineState::Waiting, false, en), "");
        assert_eq!(install_status(LineState::Done, false, en), "Done");
        assert_eq!(
            install_status(LineState::Done, true, en),
            "Already installed"
        );
        assert_eq!(install_status(LineState::Failed, false, en), "Failed");
        assert_eq!(install_status(LineState::Skipped, false, en), "Skipped");
        assert_eq!(
            install_status(LineState::Later, false, en),
            "Continues in the launcher"
        );
    }
}
