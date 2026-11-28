//! Localised strings the Rust side produces. Static UI copy lives in the
//! Slint files; this is only text that depends on runtime values or errors.

use crate::{
    app_state::{
        AntiCheat, CommonFixes, FolderSource, Game, Home, ReadyItem, ReadyStep, Validation,
    },
    client_folder::MoveError,
    detect::Origin,
    eac::{EacError, EacStatus},
    i18n::Language,
    install::{Finished, LineState},
    main_page::{
        FailureStage, LauncherAction, LauncherStage, LauncherUpdate, MainPage, Network, Offer,
        Primary, RuntimeStage, RuntimeState, Secondary, Update, View,
    },
    process::{LaunchError, RetailGame},
    selfupdate::FailureKind,
    tr,
    updater::UpdateError,
    vcruntime::{RuntimeOutcome, RuntimeReport, RuntimeStatus},
    version::{self, PatchStatus},
};

pub fn validation_text(error: Validation, language: Language) -> &'static str {
    use Validation::*;
    match error {
        PathRequired => tr!(language, "Enter your game folder."),
        PathNotAbsolute => tr!(
            language,
            "Enter a full folder path on a local drive, for example C:\\Games\\Zero Hour."
        ),
        DriveRoot => tr!(language, "Select the Zero Hour folder, not a drive root."),
        LinkedPath => tr!(
            language,
            "The game folder path must not pass through file-system links."
        ),
        MissingGameFiles => tr!(
            language,
            "The folder must contain Generals.exe and W3DZH.big."
        ),
        MissingGeneralsFiles => tr!(
            language,
            "The Generals folder must contain generals.exe and INI.big."
        ),
        NoGameSelected => tr!(language, "Switch on at least one game to continue."),
        AntiCheatRequired => tr!(language, "Choose an anti-cheat to continue."),
        AgreementRequired => tr!(language, "Accept the License Agreement to continue."),
        InvalidStage => tr!(language, "This action is not available on this page."),
    }
}

/// The title of the folder dialog that picks the Generals Online client folder.
pub fn client_folder_title(language: Language) -> &'static str {
    tr!(language, "Choose the Generals Online client folder")
}

/// Why the Generals Online client folder could not be changed (S4).
pub fn client_folder_error_text(error: &MoveError, language: Language) -> String {
    match error {
        MoveError::GameRunning => tr!(
            language,
            "Close the game before you change the client folder."
        )
        .to_owned(),
        MoveError::NotLocalAbsolute => tr!(
            language,
            "Choose a full folder path on a local drive, for example D:\\Games\\Generals Online."
        )
        .to_owned(),
        MoveError::DriveRoot => tr!(
            language,
            "Choose a folder on the drive, not the drive itself."
        )
        .to_owned(),
        MoveError::WindowsFolder => {
            tr!(language, "Choose a folder outside the Windows folder.").to_owned()
        }
        MoveError::InsideRetail => {
            tr!(language, "Choose a folder outside the game folders.").to_owned()
        }
        MoveError::Overlaps => tr!(
            language,
            "Choose a folder that is not inside the current client folder and does not hold it."
        )
        .to_owned(),
        MoveError::NotEmpty => tr!(
            language,
            "Choose an empty folder. This one holds other files."
        )
        .to_owned(),
        MoveError::LinkedPath => tr!(
            language,
            "The client folder path must not pass through file-system links."
        )
        .to_owned(),
        MoveError::Failed(error) => {
            let summary = tr!(
                language,
                "The client folder could not be moved. The current folder is still used"
            );
            format!("{summary}: {error}")
        }
    }
}

pub fn save_failed_text(error: &std::io::Error, language: Language) -> String {
    let summary = tr!(language, "Could not save your setup");
    format!("{summary}: {error}")
}

pub fn launch_error_text(error: &LaunchError, language: Language) -> String {
    match error {
        LaunchError::ExecutableMissing(name) => {
            tr!(language, "{name} was not found in the game folder.", name)
        }
        LaunchError::InvalidClientExe(name) => tr!(
            language,
            "\"{name}\" in launcher.json is not a valid client executable. Use a plain file name ending in .exe.",
            name
        ),
        LaunchError::RestartRequired(component) => tr!(
            language,
            "Windows must restart before {component} protected play is available. Restart Windows, then reopen Generals Online.",
            component
        ),
        LaunchError::Spawn(e) => format!("{}: {e}", tr!(language, "Failed to launch game")),
    }
}

/// Name and icon of where a setup game folder came from (the Games step's info box). The icon is
/// the store's logo (`steam`, `ea`: ui/assets/sources/), `disc` for a disc or disc collection and
/// `folder` otherwise.
/// Store and collection names are product names and stay untranslated.
pub fn folder_source(source: FolderSource, language: Language) -> (&'static str, &'static str) {
    match source {
        FolderSource::Detected(Origin::Steam) => ("Steam", "steam"),
        FolderSource::Detected(Origin::EaApp) => ("EA app", "ea"),
        FolderSource::Detected(Origin::FirstDecade) => ("The First Decade", "disc"),
        FolderSource::Detected(Origin::RetailDisc) => (tr!(language, "Retail disc"), "disc"),
        FolderSource::Detected(Origin::EaRegistry) => (tr!(language, "Windows registry"), "folder"),
        FolderSource::Detected(Origin::Saved) => {
            (tr!(language, "Saved by the old launcher"), "folder")
        }
        FolderSource::Detected(Origin::AppFolder | Origin::CurrentFolder) => {
            (tr!(language, "Launcher folder"), "folder")
        }
        FolderSource::Picked => (tr!(language, "Picked by hand"), "folder"),
    }
}

/// Title of the folder dialog that picks the folder of `game`.
pub fn locate_title(game: Game, language: Language) -> &'static str {
    match game {
        Game::ZeroHour => tr!(language, "Locate Command & Conquer: Generals – Zero Hour"),
        Game::Generals => tr!(language, "Locate Command & Conquer: Generals"),
    }
}

/// One line of the setup's Ready step: its name, the note under it (the game folder of a game)
/// and its status at the end edge.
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

/// The status at the end of an Installing line; `already` is a line that was done before setup.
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

/// The note under "Fix common problems" (S14, S17): one short line naming what setup fixes, the
/// INI files it moves aside (by name, Generals first), or that setup cannot fix a game folder.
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

/// The information line at the end of the Ready list for changed retail archives (S14): its name
/// (the archives by file name) and the note under it (they cannot be moved aside, so the player
/// verifies the game files). `None` without any.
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

/// The line under the Finished title: the Start menu entry when it was created.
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

/// The Finished summary chips: the games set up (Generals first), then the anti-cheat (if any).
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

/// "Setup couldn't install" after an item failed: the item and the reason.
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

/// A release id of the new feed in a readable form: `2026.11.0-rc.1-10-gbefb25f5f9-signed` reads
/// "2026.11.0 rc.1 (build 10)". The version, the pre-release tag and the number of builds after
/// the tag are kept, the commit and the `signed` mark are left to the tooltip. An id of another
/// shape is shown as it is.
pub fn readable_release(id: &str) -> String {
    let mut parts = id.split('-');
    let version = parts.next().unwrap_or_default();
    let is_version = version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    if !is_version {
        return id.to_owned();
    }
    let (mut tag, mut build) = (None, None);
    for part in parts {
        if part.bytes().all(|byte| byte.is_ascii_digit()) && !part.is_empty() {
            build = Some(part);
        } else if part == "signed"
            || (part.len() >= 8
                && part.starts_with('g')
                && part[1..].bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            // The commit and the mark of a signed build.
        } else if tag.is_none() {
            tag = Some(part);
        }
    }
    let mut text = version.to_owned();
    if let Some(tag) = tag {
        text.push(' ');
        text.push_str(tag);
    }
    if let Some(build) = build {
        text.push_str(&format!(" (build {build})"));
    }
    text
}

/// The release of the Test channel for the version picker: the installed release of its pointer,
/// else the release of the client in the game folder, else "Not installed". The second value is
/// the full id for the tooltip.
pub fn test_release_label(
    installed: Option<&str>,
    client_release: Option<&str>,
    language: Language,
) -> (String, String) {
    match (installed, client_release) {
        (Some(id), _) => (
            language.isolate(&readable_release(id)).into_owned(),
            id.to_owned(),
        ),
        (None, Some(release)) => (language.isolate(release).into_owned(), String::new()),
        (None, None) => (tr!(language, "Not installed").to_owned(), String::new()),
    }
}

/// The installed release for the version picker (`"240117"`), or "Not installed" when there is none.
pub fn release_label(release: Option<&str>, language: Language) -> String {
    match release {
        Some(v) => language.isolate(v).into_owned(),
        None => tr!(language, "Not installed").to_owned(),
    }
}

/// Text and tone (`green`, `tan`, `danger`) for the executable pill.
pub fn exe_pill(release: Option<&str>, language: Language) -> (String, &'static str) {
    match release {
        Some(v) => (language.isolate(v).into_owned(), "green"),
        None => (tr!(language, "Not installed").to_owned(), "tan"),
    }
}

/// Text and tone for the Community Patch pill.
pub fn patch_pill(status: &PatchStatus, language: Language) -> (String, &'static str) {
    match status {
        PatchStatus::Recognized(v) => (language.isolate(v).into_owned(), "green"),
        PatchStatus::Missing => (tr!(language, "Missing").to_owned(), "tan"),
        PatchStatus::Unrecognized => (tr!(language, "Unrecognized").to_owned(), "danger"),
        PatchStatus::VerificationUnavailable => {
            (tr!(language, "Could not verify").to_owned(), "tan")
        }
    }
}

pub fn play_label(language: Language) -> &'static str {
    tr!(language, "Play")
}

pub fn running_label(language: Language) -> &'static str {
    tr!(language, "Game running")
}

pub fn storage_note(data_dir: Option<&std::path::Path>, language: Language) -> String {
    match data_dir {
        Some(path) => format!(
            "{}: {}",
            tr!(language, "Test data folder"),
            language.isolate(&path.display().to_string())
        ),
        None => String::new(),
    }
}

/// The startup notice while a Windows restart is pending (spec 7).
pub fn restart_notice(component: &str, language: Language) -> String {
    tr!(
        language,
        "Restart Windows to finish {component} setup. EAC-protected play is unavailable until then.",
        component
    )
}

/// `N0` grouping with the language's separator (`1,234`, `1.234`, `1 234`). Negative counts show as zero.
pub fn format_count(value: i32, language: Language) -> String {
    let digits = value.max(0).to_string();
    let separator = language.group_separator();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push_str(separator);
        }
        out.push(ch);
    }
    out
}

/// The launcher self-update notice in the hero (empty hides it). The version is shown short
/// (`1.0.14` for `1.0.14.0`).
/// The launcher update banner across the top of the window (S24, S25). It is the only place the
/// launcher update shows, so Play and the line under it stay the game's.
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

/// The short reason of a failed launcher update.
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

/// The banner for the launcher update state of the page. `None` hides it.
pub fn launcher_banner(page: &MainPage, language: Language) -> Option<LauncherBanner> {
    let mut banner = match &page.launcher {
        LauncherUpdate::Required(version) => LauncherBanner {
            text: tr!(
                language,
                "Launcher update {version} available",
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
                    "Downloading launcher update {version} · {percent}%",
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
                "Checking launcher update {version}…",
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
                "The launcher restarts in {seconds} s to finish its update",
                seconds
            ),
            tone: "tan",
            ..LauncherBanner::default()
        },
        LauncherUpdate::Failed { reason, .. } => LauncherBanner {
            text: format!(
                "{} {}",
                tr!(language, "The launcher update failed."),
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
            LauncherAction::Update => tr!(language, "Update"),
            LauncherAction::Retry => tr!(language, "Retry"),
            LauncherAction::RestartNow => tr!(language, "Restart now"),
        }
        .to_owned();
        banner.action_enabled = enabled;
    }
    Some(banner)
}

/// The live pill of the hero when there are no counters to show (spec 13.4); empty hides it.
pub fn home_note(view: View, language: Language) -> &'static str {
    match view {
        View::Online | View::GameRunning => "",
        View::Checking => tr!(language, "Checking…"),
        View::Unavailable => tr!(language, "Online services unavailable"),
    }
}

pub fn play_offline_label(language: Language) -> &'static str {
    tr!(language, "Play offline")
}

/// The Play button label for the current page state.
pub fn play_button_label(page: &MainPage, language: Language) -> &'static str {
    if page.game_running {
        running_label(language)
    } else if page.network == Network::Unavailable {
        play_offline_label(language)
    } else {
        play_label(language)
    }
}

/// `x.x` megabytes with the language's decimal separator.
pub fn format_mb(bytes: u64, language: Language) -> String {
    #[allow(clippy::cast_precision_loss)]
    let text = format!("{:.1}", bytes as f64 / 1024.0 / 1024.0);
    if language.decimal_comma() {
        text.replace('.', ",")
    } else {
        text
    }
}

// ---- The launcher home -----------------------------------------------------------------------

/// What fixes a failed launch. The big button is the fix the launcher knows works; the small
/// Repair link is only the second thing to try when the cause is unknown.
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
                LaunchError::InvalidClientExe(_) | LaunchError::Spawn(_) => LaunchFix::Unknown,
            },
            title: tr!(language, "Could not start the game").to_owned(),
            body: launch_error_text(error, language),
        }
    }

    /// The game's processes ended while it was starting: its window never showed (a crash at
    /// start-up, or a bootstrapper that gave up without a log).
    pub fn closed_while_starting(language: Language) -> Self {
        Self {
            launch: true,
            fix: LaunchFix::Unknown,
            title: String::new(),
            body: tr!(language, "The game closed before its window opened").to_owned(),
        }
    }

    /// The Easy Anti-Cheat bootstrapper ended with a result other than "loaded" (its log): its
    /// own number and text, which are Epic's and not translated. Its codes are not a documented
    /// contract, so the cause counts as unknown.
    pub fn anticheat(code: u32, text: &str) -> Self {
        Self {
            launch: true,
            fix: LaunchFix::Unknown,
            title: String::new(),
            body: format!("Easy Anti-Cheat {code}: {text}"),
        }
    }

    /// The game folder link leads to a folder setup would refuse (S3).
    pub fn folder(error: Validation, language: Language) -> Self {
        Self {
            launch: true,
            fix: LaunchFix::Folder,
            title: tr!(language, "Could not start the game").to_owned(),
            body: validation_text(error, language).to_owned(),
        }
    }

    pub fn channel(error: &dyn std::fmt::Display, language: Language) -> Self {
        Self {
            launch: false,
            fix: LaunchFix::Unknown,
            title: tr!(language, "Could not save the client channel").to_owned(),
            body: error.to_string(),
        }
    }
}

/// What the home knows besides the page state machine: the game folder (once read), the
/// anti-cheat service check (`None` while it runs), the last failure and the launch.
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
    /// The release Play starts, as the client selector shows it; with `test_channel` it is the
    /// Ready line ("Test · 2026.11.0 rc.1").
    pub release: Option<&'a str>,
    pub test_channel: bool,
    /// The game was started and its window is not visible yet.
    pub starting: Option<Starting>,
    /// Stop was clicked once: the next click ends the game.
    pub stop_armed: bool,
    /// The player stopped the game this long ago (Stop now), since the last launch.
    pub stopped: Option<std::time::Duration>,
}

/// How long the line keeps "{game} stopped" once the update check after the game is done.
const STOPPED_FOR: std::time::Duration = std::time::Duration::from_secs(5);

/// The state of the anti-cheat row of the status list.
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

/// One value of the status list: the text and whether it needs attention (amber).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusValue {
    pub value: String,
    pub warn: bool,
}

fn status_value(value: impl Into<String>, warn: bool) -> StatusValue {
    StatusValue {
        value: value.into(),
        warn,
    }
}

fn anticheat_value(health: Anticheat<'_>, language: Language) -> StatusValue {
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

/// The Community Patch row: the version, or the status with "repair" when a repair is
/// recommended (spec 6.1: the patch is turned on and Missing or Unrecognized).
fn patch_value(home: Option<&Home>, language: Language) -> StatusValue {
    let Some(home) = home else {
        return status_value(tr!(language, "Checking…"), false);
    };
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

/// The game runtime (Visual C++) row.
fn runtime_value(page: &MainPage, language: Language) -> StatusValue {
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

/// What a click on the home's button or on the link at the end of its line does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeAction {
    /// The page's primary step (Play, Update, Retry update, Restore, Install game runtime, the
    /// launcher update, Install of a new client).
    Primary,
    /// Start the game whatever the button offers ("Play anyway").
    Play,
    /// Reinstall the current release (Options > Troubleshooting > Repair installation).
    Repair,
    /// Install the Easy Anti-Cheat service.
    InstallAnticheat,
    /// Update the installed new client to the release of its channel.
    UpdateClient,
    /// The page's secondary step: Play offline, Play anyway, or Cancel a download.
    Secondary,
    /// Ask the server again now.
    RetryNetwork,
    /// Ask before ending the game.
    Stop,
    /// End the game (the question was answered).
    StopNow,
    /// Leave the game running (the question was answered).
    KeepPlaying,
}

/// The link at the end of the home's line ("· Cancel", "· Repair").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeLink {
    pub action: HomeAction,
    pub label: String,
    pub enabled: bool,
}

/// What the launch shows between the Play click and the game window (the line under STARTING).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Starting {
    /// Nothing known yet, or a launch without Easy Anti-Cheat.
    Waiting,
    /// The bootstrapper checks the anti-cheat module (its log).
    Checking,
    /// The module is current; the game starts and loads it (its log).
    Loading,
    /// About 20 s without a window.
    Slow,
}

/// The home's one status place (design "Launcher home, one status place"): the button always
/// shows the next step, and one line under it says why or how far along it is. A problem turns
/// the button into its fix. Built by [`home_view`].
#[derive(Clone, Debug, PartialEq)]
pub struct HomeView {
    pub anticheat: StatusValue,
    pub patch: StatusValue,
    pub runtime: StatusValue,
    /// The button label (the UI writes it in capitals).
    pub primary: String,
    pub primary_enabled: bool,
    /// What a click on the button does.
    pub action: HomeAction,
    /// `play` (tan with the play triangle), `go` (tan: a fix or another step), `stop` (the running
    /// game) or `danger` (the stop question).
    pub style: &'static str,
    /// The fill of the button, 0..=1, while something downloads or installs.
    pub progress: Option<f32>,
    /// A spinner on the button (Starting, the anti-cheat setup).
    pub spinner: bool,
    /// The one line under the button: the reason or the progress. Never empty.
    pub line: String,
    /// `muted`, `tan` or `danger`.
    pub tone: &'static str,
    pub link: Option<HomeLink>,
    /// The plain Ready state: nothing else waits, so an optional step may take the button.
    pub ready: bool,
}

impl HomeView {
    fn line(mut self, tone: &'static str, line: impl Into<String>) -> Self {
        self.tone = tone;
        self.line = line.into();
        self
    }

    fn button(mut self, label: impl Into<String>, enabled: bool, action: HomeAction) -> Self {
        self.style = "go";
        self.primary = label.into();
        self.primary_enabled = enabled;
        self.action = action;
        self
    }

    fn link(mut self, action: HomeAction, label: &str, enabled: bool) -> Self {
        self.link = Some(HomeLink {
            action,
            label: label.to_owned(),
            enabled,
        });
        self
    }

    fn no_link(mut self) -> Self {
        self.link = None;
        self
    }

    fn progress(mut self, progress: f32) -> Self {
        self.progress = Some(progress);
        self
    }
}

fn version_suffix(offer: Option<&Offer>) -> String {
    offer
        .filter(|o| !o.version.is_empty())
        .map(|o| format!(" {}", o.version))
        .unwrap_or_default()
}

/// Download progress as a 0..=1 fraction and a whole percentage.
fn download_fraction(received: u64, total: u64) -> (f64, u32) {
    #[allow(clippy::cast_precision_loss)]
    let fraction = if total > 0 {
        (received as f64 / total as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let percent = (fraction * 100.0).floor() as u32;
    (fraction, percent)
}

/// "112.0 of 179.2 MB", or "Starting the download…" before the size is known.
fn download_detail(received: u64, total: u64, language: Language) -> String {
    if total == 0 {
        return tr!(language, "Starting the download…").to_owned();
    }
    tr!(
        language,
        "{received} of {total} MB",
        received = format_mb(received, language),
        total = format_mb(total, language)
    )
}

#[allow(clippy::cast_possible_truncation)]
fn fraction_f32(received: u64, total: u64) -> f32 {
    download_fraction(received, total).0 as f32
}

/// The primary button label for the current state.
fn primary_label(page: &MainPage, primary: Primary, language: Language) -> String {
    let repair = page.update.offer().is_some_and(|o| o.repair);
    match primary {
        Primary::Play => play_label(language).to_owned(),
        Primary::PlayOffline => play_offline_label(language).to_owned(),
        // The helper starts the game after a successful update (`play_after`).
        Primary::Update => tr!(language, "Update").to_owned(),
        Primary::Retry => tr!(language, "Retry update").to_owned(),
        Primary::Restore => tr!(language, "Restore").to_owned(),
        Primary::RepairGame => tr!(language, "Repair the game").to_owned(),
        Primary::InstallRuntime => tr!(language, "Install game runtime").to_owned(),
        Primary::Busy => match &page.update {
            _ if page.runtime.installing() => runtime_busy_label(&page.runtime, language),
            Update::Downloading {
                received, total, ..
            } => {
                let (_, percent) = download_fraction(*received, *total);
                if repair {
                    tr!(language, "Repairing · {percent}%", percent)
                } else {
                    tr!(language, "Downloading · {percent}%", percent)
                }
            }
            Update::Verifying(_) => tr!(language, "Verifying…").to_owned(),
            Update::WaitingForPermission(_) => tr!(language, "Waiting for permission").to_owned(),
            _ => tr!(language, "Installing…").to_owned(),
        },
    }
}

/// The game's name for the lines that name it; Zero Hour when the caller did not say.
fn game_name<'a>(facts: &HomeFacts<'a>) -> &'a str {
    if facts.game.is_empty() {
        "Zero Hour"
    } else {
        facts.game
    }
}

/// The page's secondary step as the link of the line.
fn secondary_link(page: &MainPage, language: Language) -> Option<HomeLink> {
    let (secondary, enabled) = page.secondary();
    let label = match secondary {
        Secondary::None => return None,
        Secondary::PlayOffline => tr!(language, "Play offline"),
        Secondary::Cancel => tr!(language, "Cancel"),
        Secondary::PlayAnyway => tr!(language, "Play anyway"),
    };
    Some(HomeLink {
        action: HomeAction::Secondary,
        label: label.to_owned(),
        enabled,
    })
}

/// Retail runs: Play waits without Stop, because the launcher never ends a game it did not start.
fn retail_view(view: HomeView, retail: RetailGame, language: Language) -> HomeView {
    let line = match retail {
        RetailGame::ZeroHour => tr!(
            language,
            "Retail Zero Hour is running · Close it to play or change settings"
        ),
        RetailGame::Generals => tr!(
            language,
            "Retail Generals is running · Close it to play or change settings"
        ),
        RetailGame::Unknown => tr!(
            language,
            "Retail Generals or Zero Hour is running · Close it to play or change settings"
        ),
    };
    view.button(play_label(language), false, HomeAction::Primary)
        .line("muted", line)
        .no_link()
}

/// The game was started (Starting until its window shows) or runs: STOP, which asks first.
fn running_view(view: HomeView, facts: &HomeFacts<'_>, language: Language) -> HomeView {
    let game = game_name(facts);
    if let Some(starting) = facts.starting {
        let line = match starting {
            Starting::Waiting => tr!(language, "Waiting for the game window"),
            Starting::Checking => tr!(language, "Checking anti-cheat"),
            Starting::Loading => tr!(language, "Loading anti-cheat"),
            Starting::Slow => tr!(language, "Still starting"),
        };
        let mut view = view
            .button(tr!(language, "Starting"), false, HomeAction::Primary)
            .line("muted", line)
            .no_link();
        view.spinner = true;
        return view;
    }
    if facts.stop_armed {
        let mut view = view
            .button(tr!(language, "Stop now"), true, HomeAction::StopNow)
            .line(
                "tan",
                tr!(
                    language,
                    "{game} closes without saving, an online match is lost",
                    game
                ),
            )
            .link(HomeAction::KeepPlaying, tr!(language, "Keep playing"), true);
        view.style = "danger";
        return view;
    }
    let mut view = view
        .button(tr!(language, "Stop"), true, HomeAction::Stop)
        .line(
            "muted",
            tr!(language, "{game} is running · Stop asks first", game),
        )
        .no_link();
    view.style = "stop";
    view
}

/// The launcher release check, which Play waits for. Everything after it shows in the launcher
/// update banner (`launcher_banner`).
fn launcher_view(
    page: &MainPage,
    view: HomeView,
    language: Language,
) -> Result<HomeView, HomeView> {
    Ok(match &page.launcher {
        LauncherUpdate::Checking => view.line("muted", tr!(language, "Checking for updates…")),
        _ => return Err(view),
    })
}

/// The game update and the runtime, while one of them owns the button; `Err` when neither does.
fn update_view(page: &MainPage, view: HomeView, language: Language) -> Result<HomeView, HomeView> {
    Ok(match &page.update {
        Update::Checking => view.line("muted", tr!(language, "Checking for updates…")),
        Update::Available(offer) => view.line(
            "tan",
            tr!(
                language,
                "Update available · {size} MB",
                size = format_mb(offer.size, language)
            ),
        ),
        Update::Downloading {
            received, total, ..
        } => view
            .line("muted", download_detail(*received, *total, language))
            .progress(fraction_f32(*received, *total)),
        Update::Verifying(offer) => view
            .line(
                "muted",
                tr!(
                    language,
                    "Verifying update{version}",
                    version = version_suffix(Some(offer))
                ),
            )
            .progress(1.0),
        Update::WaitingForPermission(_) => view
            .line(
                "tan",
                tr!(language, "Administrator permission installs the update"),
            )
            .progress(1.0),
        Update::Applying(_) => view
            .line(
                "muted",
                tr!(language, "The launcher restarts when it is done"),
            )
            .progress(1.0),
        // Applied by the launcher itself: no prompt and no restart.
        Update::Installing(_) => view
            .line(
                "muted",
                tr!(language, "Keep the launcher open until it is done"),
            )
            .progress(1.0),
        Update::OtherUpdateRunning => view
            .line("muted", tr!(language, "Another update is being installed"))
            .progress(1.0),
        Update::Failed {
            message,
            stage,
            restored,
            ..
        } => {
            let title = match (stage, restored) {
                (FailureStage::Prepare, _) => tr!(language, "Update failed · nothing was changed"),
                (FailureStage::Install, true) => {
                    tr!(language, "Update failed · installation restored")
                }
                (FailureStage::Install, false) => tr!(language, "Update failed"),
            };
            let body = if message.is_empty() {
                tr!(language, "An interrupted update was undone. Try again.")
            } else {
                message.as_str()
            };
            view.line("danger", format!("{title} · {body}"))
        }
        Update::RecoveryNeeded => view.line(
            "tan",
            tr!(language, "Restore your installation before playing online"),
        ),
        Update::JournalUnusable => view.line(
            "danger",
            tr!(language, "The interrupted update cannot be undone"),
        ),
        Update::Idle | Update::UpToDate | Update::ServiceUnavailable => {
            return match &page.runtime {
                RuntimeState::Installing { stage, .. } => Ok(runtime_view(*stage, view, language)),
                RuntimeState::Needed {
                    failure: Some(message),
                    ..
                } => Ok(view.line(
                    "danger",
                    format!(
                        "{}: {message}",
                        tr!(language, "The game runtime could not be installed")
                    ),
                )),
                RuntimeState::Needed { .. } => Ok(view.line(
                    "tan",
                    tr!(language, "Zero Hour needs the Microsoft Visual C++ runtime"),
                )),
                RuntimeState::Unknown | RuntimeState::Ready => Err(view),
            };
        }
    })
}

fn runtime_view(stage: RuntimeStage, view: HomeView, language: Language) -> HomeView {
    match stage {
        RuntimeStage::Downloading { received, total } => view
            .line("muted", download_detail(received, total, language))
            .progress(fraction_f32(received, total)),
        RuntimeStage::Verifying => view
            .line("muted", tr!(language, "Verifying game runtime"))
            .progress(1.0),
        RuntimeStage::WaitingForPermission => view
            .line(
                "tan",
                tr!(language, "Administrator permission installs the runtime"),
            )
            .progress(1.0),
        RuntimeStage::Applying => view
            .line(
                "muted",
                tr!(language, "The launcher restarts when it is done"),
            )
            .progress(1.0),
    }
}

/// The state → (button, line, tone, link) mapping of the home, as one pure function. The first
/// that applies wins: the running game, the anti-cheat setup, the launcher update, the game update
/// and the runtime, a failure, the network, the anti-cheat, the update service, the Community
/// Patch, and Ready with the channel and the release.
pub fn home_view(page: &MainPage, facts: &HomeFacts<'_>, language: Language) -> HomeView {
    let (primary, primary_enabled) = page.primary();
    let health = anticheat_health(facts);
    let view = HomeView {
        anticheat: anticheat_value(health, language),
        patch: patch_value(facts.installation, language),
        runtime: runtime_value(page, language),
        primary: primary_label(page, primary, language),
        primary_enabled,
        action: HomeAction::Primary,
        style: if matches!(primary, Primary::Play | Primary::PlayOffline) {
            "play"
        } else {
            "go"
        },
        progress: None,
        spinner: false,
        line: String::new(),
        tone: "muted",
        link: secondary_link(page, language),
        ready: false,
    };
    if let Some(retail) = page.retail.filter(|_| !page.client_running) {
        return retail_view(view, retail, language);
    }
    if page.game_running {
        return running_view(view, facts, language);
    }
    if facts.eac_busy {
        let mut view = view
            .button(tr!(language, "Installing…"), false, HomeAction::Primary)
            .line("muted", tr!(language, "Installing Easy Anti-Cheat…"))
            .no_link();
        view.spinner = true;
        return view;
    }
    let repair_link = |view: HomeView| {
        let enabled = page.options_enabled();
        view.link(HomeAction::Repair, tr!(language, "Repair"), enabled)
    };
    let launch_failed = |view: HomeView, error: &HomeError| {
        let view = view.line(
            "danger",
            format!("{}: {}", tr!(language, "Launch failed"), error.body),
        );
        match error.fix {
            LaunchFix::Unknown => repair_link(view),
            LaunchFix::Repair => view
                .button(
                    tr!(language, "Repair"),
                    page.options_enabled(),
                    HomeAction::Repair,
                )
                .no_link(),
            LaunchFix::Restart | LaunchFix::Folder => view.no_link(),
        }
    };
    // The update checks after the game ends are no news: the outcome of the game (a failed start,
    // a stop) stays on the line, and the button says why Play waits.
    let checking = page.launcher == LauncherUpdate::Checking || page.update == Update::Checking;
    let checking_button = |view: HomeView| {
        let mut view = view.button(tr!(language, "Checking"), false, HomeAction::Primary);
        view.spinner = true;
        view
    };
    if let Some(error) = facts.error.filter(|error| error.launch && checking) {
        return checking_button(launch_failed(view, error));
    }
    let stopped = |view: HomeView| {
        let game = game_name(facts);
        view.line("muted", tr!(language, "{game} stopped", game))
            .no_link()
    };
    if facts.stopped.is_some() && checking {
        return checking_button(stopped(view));
    }
    let view = match launcher_view(page, view, language)
        .or_else(|view| update_view(page, view, language))
    {
        Ok(view) => return view,
        Err(view) => view,
    };
    let play_anyway = |view: HomeView| {
        let enabled = page.can_play();
        view.link(HomeAction::Play, tr!(language, "Play anyway"), enabled)
    };
    if let Some(message) = facts.eac_error.filter(|_| health != Anticheat::Ready) {
        let (label, enabled) = eac_action(facts.eac_service, false, language);
        return view
            .button(
                label,
                enabled && page.options_enabled(),
                HomeAction::InstallAnticheat,
            )
            .line(
                "danger",
                format!(
                    "{}: {message}",
                    tr!(language, "Easy Anti-Cheat could not be installed")
                ),
            );
    }
    if let Some(error) = facts.error {
        return if error.launch {
            launch_failed(view, error)
        } else {
            view.line("tan", format!("{}: {}", error.title, error.body))
        };
    }
    if facts.stopped.is_some_and(|ago| ago < STOPPED_FOR) {
        return stopped(view);
    }
    match page.network {
        Network::Checking => return view.line("muted", tr!(language, "Checking network…")),
        Network::Unavailable => {
            // Offline play needs neither the anti-cheat launcher nor its service.
            return view
                .line("tan", tr!(language, "Online services unavailable"))
                .link(HomeAction::RetryNetwork, tr!(language, "Retry"), true);
        }
        Network::Online => {}
    }
    match health {
        Anticheat::LauncherMissing(name) => {
            return view
                .button(
                    tr!(language, "Repair"),
                    page.options_enabled(),
                    HomeAction::Repair,
                )
                .line(
                    "danger",
                    launch_error_text(&LaunchError::ExecutableMissing(name.to_owned()), language),
                )
                .no_link();
        }
        Anticheat::FilesMissing => {
            return play_anyway(
                view.button(
                    tr!(language, "Repair"),
                    page.options_enabled(),
                    HomeAction::Repair,
                )
                .line("tan", tr!(language, "Anti-cheat files missing")),
            );
        }
        Anticheat::NotInstalled => {
            let (label, enabled) = eac_action(facts.eac_service, false, language);
            return play_anyway(
                view.button(
                    label,
                    enabled && page.options_enabled(),
                    HomeAction::InstallAnticheat,
                )
                .line("tan", tr!(language, "Anti-cheat · needs administrator")),
            );
        }
        Anticheat::RestartRequired(component) => {
            return view.line("tan", restart_notice(component, language));
        }
        Anticheat::Checking | Anticheat::Ready | Anticheat::Unknown => {}
    }
    if page.update == Update::ServiceUnavailable {
        return view.line("tan", tr!(language, "Update service unavailable"));
    }
    if let Some(home) = facts
        .installation
        .filter(|home| version::community_patch_repair_recommended(&home.patch, home.patch_enabled))
    {
        let line = match home.patch {
            PatchStatus::Unrecognized => {
                tr!(
                    language,
                    "The Community Patch file is not a published release"
                )
            }
            _ => tr!(language, "Community Patch needs repair"),
        };
        return play_anyway(
            view.button(
                tr!(language, "Repair"),
                page.options_enabled(),
                HomeAction::Repair,
            )
            .line("tan", line),
        );
    }
    let mut view = match facts.release.filter(|release| !release.is_empty()) {
        Some(release) => {
            let channel = if facts.test_channel {
                tr!(language, "Test")
            } else {
                tr!(language, "Live")
            };
            view.line("muted", format!("{channel} · {release}"))
        }
        None => view.line("muted", tr!(language, "Ready to play")),
    };
    view.ready = true;
    view
}

/// The home of a game whose client is not installed: nothing to play or update, one line that
/// says so.
pub fn not_installed_view(view: HomeView, game: &str, language: Language) -> HomeView {
    HomeView {
        progress: None,
        spinner: false,
        ready: false,
        ..view
    }
    .button(tr!(language, "Not installed"), false, HomeAction::Primary)
    .line(
        "tan",
        tr!(
            language,
            "Generals Online for {game} is not installed yet.",
            game
        ),
    )
    .no_link()
}

/// The home of a game that no feed offers on this channel and that is not installed: nothing to
/// install, and where the game is available when the other channel offers it.
pub fn not_available_view(
    view: HomeView,
    game: &str,
    offered_on_test: bool,
    language: Language,
) -> HomeView {
    let line = if offered_on_test {
        tr!(
            language,
            "Generals Online for {game} has no release on this channel. It is available on the Test channel.",
            game
        )
    } else {
        tr!(
            language,
            "Generals Online for {game} has no release on this channel.",
            game
        )
    };
    HomeView {
        progress: None,
        spinner: false,
        ready: false,
        ..view
    }
    .button(tr!(language, "Not available"), false, HomeAction::Primary)
    .line("muted", line)
    .no_link()
}

/// The home of a game whose new client is not installed but can be: INSTALL, or the reason the
/// last install failed. A running game holds Install off, since the install refuses then.
pub fn installable_view(
    view: HomeView,
    game: &str,
    failure: Option<&str>,
    game_running: bool,
    language: Language,
) -> HomeView {
    let view = HomeView {
        progress: None,
        spinner: false,
        ready: false,
        ..view
    }
    .button(tr!(language, "Install"), !game_running, HomeAction::Primary)
    .no_link();
    if game_running {
        return view.line("tan", tr!(language, "Close the game to install."));
    }
    match failure {
        Some(reason) => view.line(
            "danger",
            format!("{}: {reason}", tr!(language, "Install failed")),
        ),
        None => view.line(
            "tan",
            tr!(
                language,
                "Generals Online for {game} is not installed yet.",
                game
            ),
        ),
    }
}

/// The home of an installed new client when its channel has a newer release (`release`) or the
/// last update failed (`failure`): UPDATE, and Play stays as the link.
pub fn client_update_view(
    view: HomeView,
    release: &str,
    failure: Option<&str>,
    language: Language,
) -> HomeView {
    let can_play = view.primary_enabled;
    let view = HomeView {
        ready: false,
        ..view
    }
    .button(tr!(language, "Update"), true, HomeAction::UpdateClient)
    .link(HomeAction::Play, tr!(language, "Play anyway"), can_play);
    match failure {
        Some(reason) => view.line(
            "danger",
            format!("{}: {reason}", tr!(language, "Update failed")),
        ),
        None => view.line(
            "tan",
            tr!(language, "Release {release} is ready to install.", release),
        ),
    }
}

/// The home of an installed new client: the Update notice when a newer release waits
/// (`update`), otherwise the last failed install or repair with a Repair link to try again, or a
/// quiet line when the last update check failed (`check_failed`), which never holds Play.
pub fn installed_client_view(
    view: HomeView,
    update: Option<&str>,
    failure: Option<&str>,
    check_failed: bool,
    language: Language,
) -> HomeView {
    match update {
        Some(release) => client_update_view(view, release, failure, language),
        None => match failure {
            Some(reason) => view
                .line(
                    "danger",
                    format!("{}: {reason}", tr!(language, "Install failed")),
                )
                .link(HomeAction::Repair, tr!(language, "Repair"), true),
            None if check_failed => {
                view.line("muted", tr!(language, "Could not check for updates"))
            }
            None => view,
        },
    }
}

/// The home of an installed new client whose channel only a newer launcher reads: the launcher
/// update banner offers the update, and the game starts only offline until then.
pub fn newer_launcher_view(view: HomeView, language: Language) -> HomeView {
    let enabled = view.primary_enabled;
    let view = view
        .button(tr!(language, "Play offline"), enabled, HomeAction::Primary)
        .line("danger", tr!(language, "A newer launcher is needed"))
        .no_link();
    HomeView {
        ready: false,
        style: "play",
        ..view
    }
}

/// The home after a Play click that waits for the running update check of the new client.
pub fn checking_before_play_view(view: HomeView, language: Language) -> HomeView {
    HomeView {
        spinner: true,
        progress: None,
        ready: false,
        ..view
    }
    .button(tr!(language, "Checking…"), false, HomeAction::Primary)
    .line("muted", tr!(language, "Checking for updates…"))
    .no_link()
}

/// The home while the new client of a game is installed: the progress and a Cancel.
pub fn installing_view(view: HomeView, done: u64, total: u64, language: Language) -> HomeView {
    HomeView {
        spinner: false,
        ready: false,
        ..view
    }
    .button(tr!(language, "Installing…"), false, HomeAction::Primary)
    .line("muted", download_detail(done, total, language))
    .progress(fraction_f32(done, total))
    .link(HomeAction::Secondary, tr!(language, "Cancel"), true)
}

/// A short sentence for an update error, shown in the action bar.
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
            // "D:" or "D:\": the message adds its own colon after the drive.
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

/// PATCH_FORMAT 6.6: the v2 check's answer could not be verified (invalid), so Play is blocked
/// until a Retry verifies it.
pub fn update_unverified_text(language: Language) -> String {
    tr!(
        language,
        "The update could not be verified. Retry, or try again later."
    )
    .to_owned()
}

fn disk_full_text(language: Language) -> &'static str {
    tr!(
        language,
        "The disk is full. Free up some space and try again."
    )
}

/// The helper's English failure message from the previous run, introduced in the language.
pub fn helper_failure_text(message: &str, language: Language) -> String {
    format!(
        "{}: {message}",
        tr!(language, "The update could not be installed")
    )
}

/// The Troubleshooting "Repair installation" result line.
pub fn repair_unavailable_text(language: Language) -> &'static str {
    tr!(
        language,
        "Repair is not available while the game runs or an update is being installed."
    )
}

/// A diagnostics row: detail, status label and tone (`green` | `tan`).
pub type DiagText = (String, &'static str, &'static str);

fn checking_row(language: Language) -> DiagText {
    (
        tr!(language, "Checking the service…").to_owned(),
        tr!(language, "Checking"),
        "tan",
    )
}

/// Diagnostics "Network connection" row.
pub fn network_row(page: &MainPage, language: Language) -> DiagText {
    match (&page.network, &page.protocol_label, page.latency_ms) {
        (Network::Online, Some(label), Some(ms)) => (
            format!("{label} · {ms} ms"),
            tr!(language, "Connected"),
            "green",
        ),
        (Network::Unavailable, ..) => (
            tr!(
                language,
                "The service did not answer; retrying automatically"
            )
            .to_owned(),
            tr!(language, "service" => "Unavailable"),
            "tan",
        ),
        _ => checking_row(language),
    }
}

/// Diagnostics "Anti-cheat service" row; `None` while the check is still running.
pub fn eac_row(status: Option<&EacStatus>, language: Language) -> DiagText {
    let Some(status) = status else {
        return checking_row(language);
    };
    match status {
        EacStatus::Installed => (
            tr!(language, "Installed for Generals Online.").to_owned(),
            tr!(language, "Installed"),
            "green",
        ),
        EacStatus::NotInstalled => (
            tr!(language, "Not installed for Generals Online.").to_owned(),
            tr!(language, "Not installed"),
            "tan",
        ),
        EacStatus::NotInstalledNoSetup => (
            tr!(
                language,
                "Not installed. Setup will be downloaded when needed."
            )
            .to_owned(),
            tr!(language, "Not installed"),
            "tan",
        ),
        EacStatus::RestartRequired { component } => (
            tr!(
                language,
                "Restart Windows to finish {component} setup.",
                component
            ),
            tr!(language, "Restart required"),
            "tan",
        ),
        EacStatus::CheckTimedOut => (
            tr!(
                language,
                "The service check timed out. Reopen Options to retry."
            )
            .to_owned(),
            tr!(language, "Unknown"),
            "tan",
        ),
        EacStatus::CheckFailed => (
            tr!(
                language,
                "Unable to check the service. Reopen Options to retry."
            )
            .to_owned(),
            tr!(language, "Unknown"),
            "tan",
        ),
    }
}

/// The Install / Repair button label and whether it can be clicked: not while the state is
/// unknown, a restart is pending or a change is running.
pub fn eac_action(
    status: Option<&EacStatus>,
    busy: bool,
    language: Language,
) -> (&'static str, bool) {
    if busy {
        return (tr!(language, "Working…"), false);
    }
    match status {
        Some(EacStatus::Installed | EacStatus::CheckTimedOut | EacStatus::CheckFailed) => {
            (tr!(language, "Repair"), true)
        }
        Some(EacStatus::NotInstalled | EacStatus::NotInstalledNoSetup) => {
            (tr!(language, "Install"), true)
        }
        Some(EacStatus::RestartRequired { .. }) => (tr!(language, "Restart required"), false),
        None => (tr!(language, "Install"), false),
    }
}

pub fn eac_error_text(error: &EacError, language: Language) -> String {
    match error {
        EacError::GameRunning => tr!(language, "Close the game before changing Easy Anti-Cheat.")
        .to_owned(),
        EacError::UacCancelled => tr!(language, "Cancelled. Administrator permission is needed to change Easy Anti-Cheat.")
        .to_owned(),
        EacError::SetupMissing => tr!(language, "The Easy Anti-Cheat setup is not available.")
        .to_owned(),
        EacError::SetupDownload(_) => tr!(language, "The Easy Anti-Cheat setup could not be downloaded. Check your connection and try again.")
        .to_owned(),
        EacError::NotVerified => tr!(language, "Setup finished, but the service state could not be verified. Reopen Options to check again.")
        .to_owned(),
        other => format!(
            "{}: {other}",
            tr!(language, "Easy Anti-Cheat change failed")
        ),
    }
}

pub fn eac_done_text(status: &EacStatus, language: Language) -> &'static str {
    match status {
        EacStatus::RestartRequired { .. } => {
            tr!(language, "Restart Windows to finish Easy Anti-Cheat setup.")
        }
        _ => tr!(language, "Easy Anti-Cheat is up to date."),
    }
}

// ---- Visual C++ runtime ----------------------------------------------------------------------

/// The primary button label while the runtime installs.
fn runtime_busy_label(state: &RuntimeState, language: Language) -> String {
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

/// A short sentence for a runtime preparation error (download, verification, the helper start).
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

/// The helper's report of a failed runtime setup (from `last-update-result.json`): the exit
/// code of the Microsoft installer, or why it never ran.
pub fn runtime_failure_text(report: &RuntimeReport, language: Language) -> String {
    // Short: the home shows it on one line of the play bar.
    match (&report.message, report.outcome) {
        (Some(detail), _) => format!("{}: {detail}", tr!(language, "Runtime setup failed")),
        (None, RuntimeOutcome::Failed(code)) => {
            tr!(language, "Runtime setup failed (exit code {code})", code)
        }
        (None, _) => String::new(),
    }
}

/// The Troubleshooting result line after the helper ran (shown after the relaunch). The flag is
/// true for an error.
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

/// A diagnostics row whose status label can carry a value: detail, label, tone.
pub type RuntimeRow = (String, String, &'static str);

/// Diagnostics "Visual C++ runtime (x86)" row; `None` while the check is still running.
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

/// The Install / Repair button label and whether it can be clicked: not while the state is
/// unknown or a change is running.
pub fn runtime_action(
    status: Option<&RuntimeStatus>,
    busy: bool,
    language: Language,
) -> (&'static str, bool) {
    if busy {
        return (tr!(language, "Working…"), false);
    }
    match status {
        Some(RuntimeStatus::Present { .. }) => (tr!(language, "Repair"), true),
        Some(RuntimeStatus::Missing | RuntimeStatus::Outdated { .. }) => {
            (tr!(language, "Install"), true)
        }
        None => (tr!(language, "Install"), false),
    }
}

/// The Troubleshooting message when an action cannot start now.
pub fn runtime_unavailable_text(language: Language) -> &'static str {
    tr!(
        language,
        "The runtime cannot be changed while the game runs or an update is being installed."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// S24 and S25: each launcher update state has its banner with its button, a failure names
    /// its kind in a translated sentence, and nothing shows while the launcher is current.
    #[test]
    fn the_launcher_banner_in_both_languages() {
        use crate::{main_page::Event, selfupdate::Version, updater::Progress};
        let v = Version([1, 0, 14, 0]);
        let mut page = MainPage::default();
        assert_eq!(launcher_banner(&page, Language::English), None);

        page.launcher = LauncherUpdate::Required(v);
        let banner = launcher_banner(&page, Language::English).unwrap();
        assert_eq!(banner.text, "Launcher update 1.0.14 available");
        assert_eq!(
            (banner.action.as_str(), banner.action_enabled),
            ("Update", true)
        );

        page.launcher = LauncherUpdate::Updating {
            version: v,
            stage: LauncherStage::Downloading {
                received: 42,
                total: 100,
            },
        };
        let banner = launcher_banner(&page, Language::English).unwrap();
        assert_eq!(banner.text, "Downloading launcher update 1.0.14 · 42%");
        assert_eq!(banner.progress, Some(0.42));
        assert_eq!(banner.action, "");
        assert_eq!(
            launcher_banner(&page, Language::German).unwrap().text,
            "Launcher-Update 1.0.14 wird geladen · 42 %"
        );
        page.reduce(Event::LauncherProgress(Progress::Verifying));
        page.reduce(Event::LauncherRestarting);
        let banner = launcher_banner(&page, Language::English).unwrap();
        assert_eq!(
            banner.text,
            "The launcher restarts in 5 s to finish its update"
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
                format!("The launcher update failed. {sentence}")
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
        // Translated, product names kept.
        let de = line(ReadyItem::Runtime, true, None, Language::German);
        assert_ne!(de.2, "Already installed");
        assert!(!de.2.is_empty());
    }

    /// S14 / S17: the fix row's name and its note: folder access, the INI files moved aside (two
    /// names at most), or the folder setup cannot fix; translated.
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
        let ini_fix = |game, names: &[&str], blocked| crate::app_state::IniFix {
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
        // Both games (S14): the Generals files first; a blocked Generals folder says so.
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

    /// S14: a changed retail archive is an information line on Ready naming the archives (by file
    /// name) with the repair in Steam or the EA app under it; none without one; translated.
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

    #[test]
    fn every_validation_has_text_in_both_languages() {
        for error in [
            Validation::PathRequired,
            Validation::PathNotAbsolute,
            Validation::DriveRoot,
            Validation::LinkedPath,
            Validation::MissingGameFiles,
            Validation::MissingGeneralsFiles,
            Validation::NoGameSelected,
            Validation::InvalidStage,
        ] {
            let en = validation_text(error, Language::English);
            let de = validation_text(error, Language::German);
            assert!(!en.is_empty() && !de.is_empty());
            assert_ne!(en, de, "{error:?}");
        }
        assert_eq!(
            validation_text(Validation::MissingGameFiles, Language::English),
            "The folder must contain Generals.exe and W3DZH.big."
        );
    }

    #[test]
    fn launch_errors_are_readable() {
        let missing = launch_error_text(
            &LaunchError::ExecutableMissing("a.exe".into()),
            Language::English,
        );
        assert!(missing.starts_with("a.exe was not found"));
        let invalid = launch_error_text(
            &LaunchError::InvalidClientExe("..\\x.exe".into()),
            Language::German,
        );
        assert!(invalid.contains("launcher.json"));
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
    fn fact_labels() {
        assert_eq!(release_label(Some("240117"), Language::English), "240117");
        assert_eq!(release_label(None, Language::English), "Not installed");
        assert_eq!(release_label(None, Language::German), "Nicht installiert");
        assert_eq!(
            patch_pill(&PatchStatus::Unrecognized, Language::English).1,
            "danger"
        );
        assert_eq!(exe_pill(None, Language::English).0, "Not installed");
        assert_eq!(
            exe_pill(Some("1"), Language::English),
            ("1".into(), "green")
        );
    }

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
        // A disabled patch recommends no repair; "could not verify" never does.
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
    fn folder_sources_have_a_name_and_an_icon() {
        let sources = [
            Origin::AppFolder,
            Origin::Saved,
            Origin::EaRegistry,
            Origin::RetailDisc,
            Origin::EaApp,
            Origin::FirstDecade,
            Origin::CurrentFolder,
            Origin::Steam,
        ]
        .map(FolderSource::Detected);
        for source in sources.into_iter().chain([FolderSource::Picked]) {
            let (name, icon) = folder_source(source, Language::German);
            assert!(!name.is_empty(), "{source:?}");
            assert!(
                ["steam", "ea", "disc", "folder"].contains(&icon),
                "{source:?}"
            );
        }
        // The stores show their own logo (ui/assets/sources/).
        assert_eq!(
            folder_source(FolderSource::Detected(Origin::Steam), Language::German),
            ("Steam", "steam")
        );
        assert_eq!(
            folder_source(FolderSource::Detected(Origin::EaApp), Language::German),
            ("EA app", "ea")
        );
        assert_eq!(
            folder_source(FolderSource::Picked, Language::English).0,
            "Picked by hand"
        );
        assert_eq!(
            folder_source(
                FolderSource::Detected(Origin::RetailDisc),
                Language::English
            )
            .0,
            "Retail disc"
        );
        // An EA-key folder without the disc's evidence is not called a disc.
        assert_eq!(
            folder_source(
                FolderSource::Detected(Origin::EaRegistry),
                Language::English
            )
            .0,
            "Windows registry"
        );
    }

    #[test]
    fn each_game_has_its_folder_dialog_title() {
        assert_eq!(
            locate_title(Game::Generals, Language::English),
            "Locate Command & Conquer: Generals"
        );
        assert_eq!(
            locate_title(Game::ZeroHour, Language::English),
            "Locate Command & Conquer: Generals – Zero Hour"
        );
    }

    #[test]
    fn storage_note_only_shows_for_a_data_dir() {
        assert_eq!(storage_note(None, Language::English), "");
        assert!(
            storage_note(Some(std::path::Path::new("C:\\x")), Language::German)
                .starts_with("Testdatenordner")
        );
    }

    #[test]
    fn counts_use_the_language_grouping() {
        assert_eq!(format_count(0, Language::English), "0");
        assert_eq!(format_count(999, Language::English), "999");
        assert_eq!(format_count(1234, Language::English), "1,234");
        assert_eq!(format_count(1_234_567, Language::German), "1.234.567");
        assert_eq!(format_count(-5, Language::English), "0");
    }

    #[test]
    fn home_states_have_spec_copy() {
        assert_eq!(home_note(View::Checking, Language::English), "Checking…");
        assert_eq!(
            home_note(View::Unavailable, Language::German),
            "Online-Dienste nicht verfügbar"
        );
        assert_eq!(home_note(View::GameRunning, Language::English), "");
        assert_eq!(home_note(View::Online, Language::German), "");
        let mut page = MainPage::default();
        assert_eq!(play_button_label(&page, Language::English), "Play");
        page.network = Network::Unavailable;
        assert_eq!(play_button_label(&page, Language::English), "Play offline");
        page.game_running = true;
        assert_eq!(play_button_label(&page, Language::German), "Spiel läuft");
    }

    #[test]
    fn eac_rows_and_actions_cover_every_status() {
        let restart = EacStatus::RestartRequired {
            component: "Easy Anti-Cheat".into(),
        };
        for status in [
            EacStatus::Installed,
            EacStatus::NotInstalled,
            EacStatus::NotInstalledNoSetup,
            restart.clone(),
            EacStatus::CheckTimedOut,
            EacStatus::CheckFailed,
        ] {
            for language in [Language::English, Language::German] {
                let (detail, label, tone) = eac_row(Some(&status), language);
                assert!(!detail.is_empty() && !label.is_empty());
                assert!(tone == "green" || tone == "tan");
                assert!(!eac_action(Some(&status), false, language).0.is_empty());
                assert!(!eac_done_text(&status, language).is_empty());
            }
        }
        let action = |status: &EacStatus| eac_action(Some(status), false, Language::English);
        assert_eq!(action(&EacStatus::Installed), ("Repair", true));
        assert_eq!(action(&EacStatus::NotInstalled), ("Install", true));
        assert!(!action(&restart).1);
        assert!(!eac_action(Some(&EacStatus::Installed), true, Language::English).1);
        assert!(!eac_action(None, false, Language::English).1);
        assert!(
            eac_error_text(&EacError::UacCancelled, Language::English).starts_with("Cancelled")
        );
        assert!(eac_error_text(&EacError::ExitCode(5), Language::English).contains("exit code 5"));
    }

    #[test]
    fn network_row_reports_protocol_and_latency() {
        let mut page = MainPage::default();
        assert_eq!(network_row(&page, Language::English).1, "Checking");
        page.network = Network::Online;
        page.protocol_label = Some("HTTP/2.0 · primary".into());
        page.latency_ms = Some(83);
        let (detail, status, tone) = network_row(&page, Language::English);
        assert_eq!(detail, "HTTP/2.0 · primary · 83 ms");
        assert_eq!((status, tone), ("Connected", "green"));
        page.network = Network::Unavailable;
        assert_eq!(network_row(&page, Language::English).2, "tan");
    }

    // ---- The launcher home: state -> (button, line, tone) ---------------------------------------

    fn healthy_home() -> Home {
        Home {
            release: Some("240117".into()),
            client_release: None,
            legacy_release: Some("240117".into()),
            patch: PatchStatus::Recognized("1.0.1".into()),
            patch_enabled: true,
            anticheat_provider: "easyanticheat".into(),
            anticheat_available: true,
            anticheat_installed: vec!["easyanticheat"],
            new_client: false,
            eos_p2p: true,
            eos_plugin_installed: false,
            eac_launcher: Some(crate::process::EacLauncherFile {
                name: crate::process::EAC_EXE.into(),
                present: true,
            }),
        }
    }

    fn online_page() -> MainPage {
        MainPage {
            network: Network::Online,
            update: Update::UpToDate,
            runtime: RuntimeState::Ready,
            ..MainPage::default()
        }
    }

    fn offer(repair: bool) -> Offer {
        Offer {
            version: "240214".into(),
            size: 187_904_819,
            repair,
        }
    }

    /// The home view of a page with a healthy installation and a running anti-cheat service.
    fn view_of(page: &MainPage) -> HomeView {
        let (home, service) = (healthy_home(), EacStatus::Installed);
        home_view(
            page,
            &HomeFacts {
                installation: Some(&home),
                eac_service: Some(&service),
                ..HomeFacts::default()
            },
            Language::English,
        )
    }

    #[test]
    fn a_release_id_reads_as_the_version_the_tag_and_the_build() {
        for (id, readable) in [
            (
                "2026.11.0-rc.1-10-gbefb25f5f9-signed",
                "2026.11.0 rc.1 (build 10)",
            ),
            ("2026.11.0-rc.1-10-gbefb25f5f9", "2026.11.0 rc.1 (build 10)"),
            ("2026.11.0-rc.1", "2026.11.0 rc.1"),
            ("2026.11.0-10-gabcdef0123", "2026.11.0 (build 10)"),
            ("2026.11.0", "2026.11.0"),
            ("nightly-42", "nightly-42"),
            ("", ""),
        ] {
            assert_eq!(readable_release(id), readable, "{id}");
        }
    }

    #[test]
    fn the_test_channel_shows_its_release_and_keeps_the_full_id_for_the_tooltip() {
        let id = "2026.11.0-rc.1-10-gbefb25f5f9-signed";
        let english = Language::English;
        assert_eq!(
            test_release_label(Some(id), Some("2026.11.0"), english),
            ("2026.11.0 rc.1 (build 10)".to_owned(), id.to_owned())
        );
        // Without a pointer's release the client in the game folder says what it is.
        assert_eq!(
            test_release_label(None, Some("2026.11.0"), english),
            ("2026.11.0".to_owned(), String::new())
        );
        assert_eq!(
            test_release_label(None, None, english),
            ("Not installed".to_owned(), String::new())
        );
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
            "LauncherMissing(\"EAC_LaunchGeneralsOnline.exe\")"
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
            "LauncherMissing(\"EAC_LaunchGeneralsOnline.exe\")"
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

    /// One home state: the page and every fact, healthy and online unless a row changes it.
    #[derive(Clone)]
    struct Case {
        page: MainPage,
        home: Option<Home>,
        service: Option<EacStatus>,
        eac_busy: bool,
        eac_error: Option<&'static str>,
        error: Option<HomeError>,
        starting: Option<Starting>,
        stop_armed: bool,
        stopped: Option<std::time::Duration>,
        release: Option<&'static str>,
        test_channel: bool,
    }

    impl Case {
        fn new() -> Self {
            Self {
                page: online_page(),
                home: Some(healthy_home()),
                service: Some(EacStatus::Installed),
                eac_busy: false,
                eac_error: None,
                error: None,
                starting: None,
                stop_armed: false,
                stopped: None,
                release: Some("2026.11.0 rc.1"),
                test_channel: true,
            }
        }

        fn page(mut self, change: impl FnOnce(&mut MainPage)) -> Self {
            change(&mut self.page);
            self
        }

        fn home(mut self, change: impl FnOnce(&mut Home)) -> Self {
            change(self.home.as_mut().unwrap());
            self
        }

        fn view(&self, language: Language) -> HomeView {
            home_view(
                &self.page,
                &HomeFacts {
                    installation: self.home.as_ref(),
                    eac_service: self.service.as_ref(),
                    eac_busy: self.eac_busy,
                    eac_error: self.eac_error,
                    error: self.error.as_ref(),
                    game: "Zero Hour",
                    release: self.release,
                    test_channel: self.test_channel,
                    starting: self.starting,
                    stop_armed: self.stop_armed,
                    stopped: self.stopped,
                },
                language,
            )
        }
    }

    /// `(button, enabled, action, line, tone, link)` of a view, for the table.
    type Shown = (
        String,
        bool,
        HomeAction,
        String,
        &'static str,
        Option<(String, HomeAction, bool)>,
    );

    fn shown(view: &HomeView) -> Shown {
        (
            view.primary.clone(),
            view.primary_enabled,
            view.action,
            view.line.clone(),
            view.tone,
            view.link
                .as_ref()
                .map(|link| (link.label.clone(), link.action, link.enabled)),
        )
    }

    fn row(
        button: &str,
        enabled: bool,
        action: HomeAction,
        line: &str,
        tone: &'static str,
        link: Option<(&str, HomeAction)>,
    ) -> Shown {
        (
            button.into(),
            enabled,
            action,
            line.into(),
            tone,
            link.map(|(label, action)| (label.into(), action, true)),
        )
    }

    /// T25: every home state maps to one button, one line and its tone, and at most one link.
    #[test]
    fn each_home_state_maps_to_a_button_a_line_and_a_tone() {
        use HomeAction::*;
        let version = crate::selfupdate::Version([1, 0, 14, 0]);
        let downloading = |repair| Update::Downloading {
            offer: offer(repair),
            received: 116_391_936,
            total: 187_904_819,
        };
        let launch_error = HomeError::launch(
            &LaunchError::ExecutableMissing("EAC_LaunchGeneralsOnline.exe".into()),
            Language::English,
        );
        let table: Vec<(&str, Case, Shown)> = vec![
            // Ready: the channel and the release.
            (
                "ready",
                Case::new(),
                row(
                    "Play",
                    true,
                    Primary,
                    "Test · 2026.11.0 rc.1",
                    "muted",
                    None,
                ),
            ),
            (
                "ready live",
                Case {
                    test_channel: false,
                    release: Some("240117"),
                    ..Case::new()
                },
                row("Play", true, Primary, "Live · 240117", "muted", None),
            ),
            (
                "ready without a release",
                Case {
                    release: None,
                    ..Case::new()
                },
                row("Play", true, Primary, "Ready to play", "muted", None),
            ),
            // The network.
            (
                "checking network",
                Case::new().page(|p| p.network = Network::Checking),
                row("Play", false, Primary, "Checking network…", "muted", None),
            ),
            (
                "offline",
                Case::new().page(|p| p.network = Network::Unavailable),
                row(
                    "Play offline",
                    true,
                    Primary,
                    "Online services unavailable",
                    "tan",
                    Some(("Retry", RetryNetwork)),
                ),
            ),
            // The game.
            (
                "starting",
                Case {
                    starting: Some(Starting::Waiting),
                    ..Case::new().page(|p| p.game_running = true)
                },
                row(
                    "Starting",
                    false,
                    Primary,
                    "Waiting for the game window",
                    "muted",
                    None,
                ),
            ),
            (
                "starting, checking anti-cheat",
                Case {
                    starting: Some(Starting::Checking),
                    ..Case::new().page(|p| p.game_running = true)
                },
                row(
                    "Starting",
                    false,
                    Primary,
                    "Checking anti-cheat",
                    "muted",
                    None,
                ),
            ),
            (
                "starting, loading anti-cheat",
                Case {
                    starting: Some(Starting::Loading),
                    ..Case::new().page(|p| p.game_running = true)
                },
                row(
                    "Starting",
                    false,
                    Primary,
                    "Loading anti-cheat",
                    "muted",
                    None,
                ),
            ),
            (
                "starting, slow",
                Case {
                    starting: Some(Starting::Slow),
                    ..Case::new().page(|p| p.game_running = true)
                },
                row("Starting", false, Primary, "Still starting", "muted", None),
            ),
            (
                "running",
                Case::new().page(|p| p.game_running = true),
                row(
                    "Stop",
                    true,
                    Stop,
                    "Zero Hour is running · Stop asks first",
                    "muted",
                    None,
                ),
            ),
            (
                "retail zero hour running",
                Case::new().page(|p| {
                    p.game_running = true;
                    p.retail = Some(RetailGame::ZeroHour);
                }),
                row(
                    "Play",
                    false,
                    Primary,
                    "Retail Zero Hour is running · Close it to play or change settings",
                    "muted",
                    None,
                ),
            ),
            (
                "retail game of an unknown folder running",
                Case::new().page(|p| {
                    p.game_running = true;
                    p.retail = Some(RetailGame::Unknown);
                }),
                row(
                    "Play",
                    false,
                    Primary,
                    "Retail Generals or Zero Hour is running · Close it to play or change settings",
                    "muted",
                    None,
                ),
            ),
            (
                "stop asked",
                Case {
                    stop_armed: true,
                    ..Case::new().page(|p| p.game_running = true)
                },
                row(
                    "Stop now",
                    true,
                    StopNow,
                    "Zero Hour closes without saving, an online match is lost",
                    "tan",
                    Some(("Keep playing", KeepPlaying)),
                ),
            ),
            (
                // A known cause: the button is its fix, and Play would only fail again.
                "launch failed, a file is missing",
                Case {
                    error: Some(launch_error.clone()),
                    ..Case::new()
                },
                row(
                    "Repair",
                    true,
                    Repair,
                    "Launch failed: EAC_LaunchGeneralsOnline.exe was not found in the game folder.",
                    "danger",
                    None,
                ),
            ),
            (
                // An unknown cause: Play stays, Repair is the second thing to try.
                "launch failed, the system refused to start it",
                Case {
                    error: Some(HomeError::launch(
                        &LaunchError::Spawn(std::io::Error::other(
                            "Access is denied. (os error 5)",
                        )),
                        Language::English,
                    )),
                    ..Case::new()
                },
                row(
                    "Play",
                    true,
                    Primary,
                    "Launch failed: Failed to launch game: Access is denied. (os error 5)",
                    "danger",
                    Some(("Repair", Repair)),
                ),
            ),
            (
                // A restart is the fix, and the launcher cannot do it: no Repair.
                "launch failed, Windows must restart",
                Case {
                    error: Some(HomeError::launch(
                        &LaunchError::RestartRequired("Easy Anti-Cheat".into()),
                        Language::English,
                    )),
                    ..Case::new()
                },
                row(
                    "Play",
                    true,
                    Primary,
                    "Launch failed: Windows must restart before Easy Anti-Cheat protected play is available. Restart Windows, then reopen Generals Online.",
                    "danger",
                    None,
                ),
            ),
            (
                "the bootstrapper refused the client",
                Case {
                    error: Some(HomeError::anticheat(
                        210,
                        "Unrecognized game client. Cannot continue.",
                    )),
                    ..Case::new()
                },
                row(
                    "Play",
                    true,
                    Primary,
                    "Launch failed: Easy Anti-Cheat 210: Unrecognized game client. Cannot continue.",
                    "danger",
                    Some(("Repair", Repair)),
                ),
            ),
            (
                "launch failed, then the update check after the game",
                Case {
                    error: Some(HomeError::closed_while_starting(Language::English)),
                    ..Case::new().page(|p| p.update = Update::Checking)
                },
                row(
                    "Checking",
                    false,
                    Primary,
                    "Launch failed: The game closed before its window opened",
                    "danger",
                    Some(("Repair", Repair)),
                ),
            ),
            (
                "stopped, then the update check after the game",
                Case {
                    stopped: Some(Duration::from_secs(30)),
                    ..Case::new().page(|p| p.update = Update::Checking)
                },
                row(
                    "Checking",
                    false,
                    Primary,
                    "Zero Hour stopped",
                    "muted",
                    None,
                ),
            ),
            (
                "stopped a moment ago",
                Case {
                    stopped: Some(Duration::from_secs(1)),
                    ..Case::new()
                },
                row("Play", true, Primary, "Zero Hour stopped", "muted", None),
            ),
            (
                "stopped a while ago",
                Case {
                    stopped: Some(Duration::from_secs(30)),
                    ..Case::new()
                },
                row(
                    "Play",
                    true,
                    Primary,
                    "Test · 2026.11.0 rc.1",
                    "muted",
                    None,
                ),
            ),
            (
                "the game closed while starting",
                Case {
                    error: Some(HomeError::closed_while_starting(Language::English)),
                    ..Case::new()
                },
                row(
                    "Play",
                    true,
                    Primary,
                    "Launch failed: The game closed before its window opened",
                    "danger",
                    Some(("Repair", Repair)),
                ),
            ),
            (
                "channel not saved",
                Case {
                    error: Some(HomeError::channel(&"Access denied", Language::English)),
                    ..Case::new()
                },
                row(
                    "Play",
                    true,
                    Primary,
                    "Could not save the client channel: Access denied",
                    "tan",
                    None,
                ),
            ),
            // The game update.
            (
                "checking for updates",
                Case::new().page(|p| p.update = Update::Checking),
                row(
                    "Play",
                    false,
                    Primary,
                    "Checking for updates…",
                    "muted",
                    None,
                ),
            ),
            (
                "update available",
                Case::new().page(|p| p.update = Update::Available(offer(false))),
                row(
                    "Update",
                    true,
                    Primary,
                    "Update available · 179.2 MB",
                    "tan",
                    None,
                ),
            ),
            (
                "update available, server unreachable",
                Case::new().page(|p| {
                    p.update = Update::Available(offer(false));
                    p.network = Network::Unavailable;
                }),
                row(
                    "Update",
                    true,
                    Primary,
                    "Update available · 179.2 MB",
                    "tan",
                    Some(("Play offline", Secondary)),
                ),
            ),
            (
                "updating",
                Case::new().page(|p| p.update = downloading(false)),
                row(
                    "Downloading · 61%",
                    false,
                    Primary,
                    "111.0 of 179.2 MB",
                    "muted",
                    Some(("Cancel", Secondary)),
                ),
            ),
            (
                "repairing",
                Case::new().page(|p| p.update = downloading(true)),
                row(
                    "Repairing · 61%",
                    false,
                    Primary,
                    "111.0 of 179.2 MB",
                    "muted",
                    Some(("Cancel", Secondary)),
                ),
            ),
            (
                "verifying",
                Case::new().page(|p| p.update = Update::Verifying(offer(false))),
                row(
                    "Verifying…",
                    false,
                    Primary,
                    "Verifying update 240214",
                    "muted",
                    Some(("Cancel", Secondary)),
                ),
            ),
            (
                "waiting for permission",
                Case::new().page(|p| p.update = Update::WaitingForPermission(offer(false))),
                row(
                    "Waiting for permission",
                    false,
                    Primary,
                    "Administrator permission installs the update",
                    "tan",
                    None,
                ),
            ),
            (
                "applying",
                Case::new().page(|p| p.update = Update::Applying(Some(offer(false)))),
                row(
                    "Installing…",
                    false,
                    Primary,
                    "The launcher restarts when it is done",
                    "muted",
                    None,
                ),
            ),
            (
                "installing here",
                Case::new().page(|p| p.update = Update::Installing(Some(offer(false)))),
                row(
                    "Installing…",
                    false,
                    Primary,
                    "Keep the launcher open until it is done",
                    "muted",
                    None,
                ),
            ),
            (
                "another update",
                Case::new().page(|p| p.update = Update::OtherUpdateRunning),
                row(
                    "Installing…",
                    false,
                    Primary,
                    "Another update is being installed",
                    "muted",
                    None,
                ),
            ),
            (
                "update failed",
                Case::new().page(|p| {
                    p.update = Update::Failed {
                        offer: Some(offer(false)),
                        message: "Access to GeneralsOnlineZH_60.exe was denied.".into(),
                        stage: FailureStage::Prepare,
                        restored: false,
                    }
                }),
                row(
                    "Retry update",
                    true,
                    Primary,
                    "Update failed · nothing was changed · Access to GeneralsOnlineZH_60.exe was denied.",
                    "danger",
                    None,
                ),
            ),
            (
                "update undone",
                Case::new().page(|p| {
                    p.update = Update::Failed {
                        offer: None,
                        message: String::new(),
                        stage: FailureStage::Install,
                        restored: true,
                    }
                }),
                row(
                    "Retry update",
                    true,
                    Primary,
                    "Update failed · installation restored · An interrupted update was undone. Try again.",
                    "danger",
                    None,
                ),
            ),
            (
                "recovery",
                Case::new().page(|p| p.update = Update::RecoveryNeeded),
                row(
                    "Restore",
                    true,
                    Primary,
                    "Restore your installation before playing online",
                    "tan",
                    Some(("Play anyway", Secondary)),
                ),
            ),
            (
                "journal unusable",
                Case::new().page(|p| p.update = Update::JournalUnusable),
                row(
                    "Repair the game",
                    true,
                    Primary,
                    "The interrupted update cannot be undone",
                    "danger",
                    Some(("Play anyway", Secondary)),
                ),
            ),
            (
                "update service down",
                Case::new().page(|p| p.update = Update::ServiceUnavailable),
                row(
                    "Play",
                    true,
                    Primary,
                    "Update service unavailable",
                    "tan",
                    None,
                ),
            ),
            // The launcher's own update: past its check it shows only in its banner.
            (
                "launcher check",
                Case::new().page(|p| p.launcher = LauncherUpdate::Checking),
                row(
                    "Play",
                    false,
                    Primary,
                    "Checking for updates…",
                    "muted",
                    None,
                ),
            ),
            (
                "launcher required",
                Case::new().page(|p| p.launcher = LauncherUpdate::Required(version)),
                row(
                    "Play",
                    false,
                    Primary,
                    "Test · 2026.11.0 rc.1",
                    "muted",
                    None,
                ),
            ),
            (
                "launcher downloading",
                Case::new().page(|p| {
                    p.launcher = LauncherUpdate::Updating {
                        version,
                        stage: LauncherStage::Downloading {
                            received: 3 * 1024 * 1024,
                            total: 6 * 1024 * 1024,
                        },
                    }
                }),
                row(
                    "Play",
                    false,
                    Primary,
                    "Test · 2026.11.0 rc.1",
                    "muted",
                    None,
                ),
            ),
            (
                "launcher restarting",
                Case::new().page(|p| {
                    p.launcher = LauncherUpdate::Updating {
                        version,
                        stage: LauncherStage::Restarting { seconds: 5 },
                    }
                }),
                row(
                    "Play",
                    false,
                    Primary,
                    "Test · 2026.11.0 rc.1",
                    "muted",
                    None,
                ),
            ),
            (
                "launcher failed",
                Case::new().page(|p| {
                    p.launcher = LauncherUpdate::Failed {
                        version,
                        reason: FailureKind::Signature,
                    }
                }),
                row(
                    "Play",
                    true,
                    Primary,
                    "Test · 2026.11.0 rc.1",
                    "muted",
                    None,
                ),
            ),
            // The runtime.
            (
                "runtime missing",
                Case::new().page(|p| {
                    p.runtime = RuntimeState::Needed {
                        outdated: false,
                        failure: None,
                    }
                }),
                row(
                    "Install game runtime",
                    true,
                    Primary,
                    "Zero Hour needs the Microsoft Visual C++ runtime",
                    "tan",
                    Some(("Play anyway", Secondary)),
                ),
            ),
            (
                "runtime failed",
                Case::new().page(|p| {
                    p.runtime = RuntimeState::Needed {
                        outdated: false,
                        failure: Some("Runtime setup failed (exit code 1603)".into()),
                    }
                }),
                row(
                    "Install game runtime",
                    true,
                    Primary,
                    "The game runtime could not be installed: Runtime setup failed (exit code 1603)",
                    "danger",
                    Some(("Play anyway", Secondary)),
                ),
            ),
            (
                "runtime downloading",
                Case::new().page(|p| {
                    p.runtime = RuntimeState::Installing {
                        stage: RuntimeStage::Downloading {
                            received: 3 * 1024 * 1024,
                            total: 6 * 1024 * 1024,
                        },
                        action: crate::vcruntime::RuntimeAction::Install,
                        outdated: false,
                    }
                }),
                row(
                    "Downloading · 50%",
                    false,
                    Primary,
                    "3.0 of 6.0 MB",
                    "muted",
                    Some(("Cancel", Secondary)),
                ),
            ),
            // The anti-cheat: the button becomes the fix.
            (
                "anti-cheat not installed",
                Case {
                    service: Some(EacStatus::NotInstalled),
                    ..Case::new()
                },
                row(
                    "Install",
                    true,
                    InstallAnticheat,
                    "Anti-cheat · needs administrator",
                    "tan",
                    Some(("Play anyway", Play)),
                ),
            ),
            (
                "anti-cheat launcher missing",
                Case::new().home(|h| h.eac_launcher.as_mut().unwrap().present = false),
                row(
                    "Repair",
                    true,
                    Repair,
                    "EAC_LaunchGeneralsOnline.exe was not found in the game folder.",
                    "danger",
                    None,
                ),
            ),
            (
                "anti-cheat files missing",
                Case::new().home(|h| h.anticheat_available = false),
                row(
                    "Repair",
                    true,
                    Repair,
                    "Anti-cheat files missing",
                    "tan",
                    Some(("Play anyway", Play)),
                ),
            ),
            (
                "anti-cheat restart",
                Case {
                    service: Some(EacStatus::RestartRequired {
                        component: "Easy Anti-Cheat".into(),
                    }),
                    ..Case::new()
                },
                row(
                    "Play",
                    true,
                    Primary,
                    "Restart Windows to finish Easy Anti-Cheat setup. EAC-protected play is unavailable until then.",
                    "tan",
                    None,
                ),
            ),
            (
                "anti-cheat setup running",
                Case {
                    service: Some(EacStatus::NotInstalled),
                    eac_busy: true,
                    ..Case::new()
                },
                row(
                    "Installing…",
                    false,
                    Primary,
                    "Installing Easy Anti-Cheat…",
                    "muted",
                    None,
                ),
            ),
            (
                "anti-cheat setup failed",
                Case {
                    service: Some(EacStatus::NotInstalled),
                    eac_error: Some("The setup was refused"),
                    ..Case::new()
                },
                row(
                    "Install",
                    true,
                    InstallAnticheat,
                    "Easy Anti-Cheat could not be installed: The setup was refused",
                    "danger",
                    None,
                ),
            ),
            (
                "anti-cheat ready again after a failure",
                Case {
                    eac_error: Some("The setup was refused"),
                    ..Case::new()
                },
                row(
                    "Play",
                    true,
                    Primary,
                    "Test · 2026.11.0 rc.1",
                    "muted",
                    None,
                ),
            ),
            // Offline play needs neither the launcher nor the service.
            (
                "offline without the anti-cheat",
                Case {
                    service: Some(EacStatus::NotInstalled),
                    ..Case::new()
                        .page(|p| p.network = Network::Unavailable)
                        .home(|h| h.eac_launcher.as_mut().unwrap().present = false)
                },
                row(
                    "Play offline",
                    true,
                    Primary,
                    "Online services unavailable",
                    "tan",
                    Some(("Retry", RetryNetwork)),
                ),
            ),
            // The Community Patch.
            (
                "patch missing",
                Case::new().home(|h| h.patch = PatchStatus::Missing),
                row(
                    "Repair",
                    true,
                    Repair,
                    "Community Patch needs repair",
                    "tan",
                    Some(("Play anyway", Play)),
                ),
            ),
            (
                "patch unrecognized",
                Case::new().home(|h| h.patch = PatchStatus::Unrecognized),
                row(
                    "Repair",
                    true,
                    Repair,
                    "The Community Patch file is not a published release",
                    "tan",
                    Some(("Play anyway", Play)),
                ),
            ),
        ];
        let mut failures = Vec::new();
        for (name, case, expected) in &table {
            let actual = shown(&case.view(Language::English));
            if actual != *expected {
                failures.push(format!("{name}:\n  got  {actual:?}\n  want {expected:?}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn the_button_carries_the_progress_the_spinner_and_the_stop_style() {
        let case = Case::new().page(|p| {
            p.update = Update::Downloading {
                offer: offer(false),
                received: 50,
                total: 100,
            }
        });
        let view = case.view(Language::English);
        assert_eq!(
            (view.progress, view.spinner, view.style),
            (Some(0.5), false, "go")
        );
        // The play triangle is on Play only, never on a fix.
        assert_eq!(Case::new().view(Language::English).style, "play");
        let fix = Case::new()
            .home(|h| h.patch = PatchStatus::Missing)
            .view(Language::English);
        assert_eq!(fix.style, "go");
        let starting = Case {
            starting: Some(Starting::Waiting),
            ..Case::new().page(|p| p.game_running = true)
        }
        .view(Language::English);
        assert!(starting.spinner && starting.progress.is_none());
        let running = Case::new()
            .page(|p| p.game_running = true)
            .view(Language::English);
        assert_eq!((running.style, running.spinner), ("stop", false));
        let asked = Case {
            stop_armed: true,
            ..Case::new().page(|p| p.game_running = true)
        }
        .view(Language::English);
        assert_eq!(asked.style, "danger");
        // Only the plain Ready state lets an optional step (a new client's update) take the button.
        assert!(Case::new().view(Language::English).ready);
        assert!(
            !Case::new()
                .home(|h| h.patch = PatchStatus::Missing)
                .view(Language::English)
                .ready
        );
        // Translated, never English in German.
        let de = Case::new()
            .page(|p| p.game_running = true)
            .view(Language::German);
        assert_ne!(de.primary, "Stop");
    }

    #[test]
    fn the_client_views_turn_the_button_into_install_or_update() {
        let base = view_of(&online_page());
        let english = Language::English;
        let install = installable_view(base.clone(), "Generals", None, false, english);
        assert_eq!(
            shown(&install),
            row(
                "Install",
                true,
                HomeAction::Primary,
                "Generals Online for Generals is not installed yet.",
                "tan",
                None
            )
        );
        let failed = installable_view(base.clone(), "Generals", Some("HTTP 404"), false, english);
        assert_eq!(
            (failed.line.as_str(), failed.tone, failed.primary_enabled),
            ("Install failed: HTTP 404", "danger", true)
        );
        // S9: a running game holds Install off with the reason, and the last failure waits.
        let held = installable_view(base.clone(), "Generals", Some("HTTP 404"), true, english);
        assert_eq!(
            (held.line.as_str(), held.tone, held.primary_enabled),
            ("Close the game to install.", "tan", false)
        );
        let running = installing_view(base.clone(), 3 * 1024 * 1024, 6 * 1024 * 1024, english);
        assert_eq!(
            shown(&running),
            row(
                "Installing…",
                false,
                HomeAction::Primary,
                "3.0 of 6.0 MB",
                "muted",
                Some(("Cancel", HomeAction::Secondary))
            )
        );
        assert_eq!(running.progress, Some(0.5));
        let update = client_update_view(base.clone(), "2026.11.1", None, english);
        assert_eq!(
            shown(&update),
            row(
                "Update",
                true,
                HomeAction::UpdateClient,
                "Release 2026.11.1 is ready to install.",
                "tan",
                Some(("Play anyway", HomeAction::Play))
            )
        );
        let update_failed =
            client_update_view(base.clone(), "2026.11.1", Some("HTTP 404"), english);
        assert_eq!(
            (update_failed.line.as_str(), update_failed.tone),
            ("Update failed: HTTP 404", "danger")
        );
        let repair_failed =
            installed_client_view(base.clone(), None, Some("HTTP 404"), false, english);
        assert_eq!(
            shown(&repair_failed),
            row(
                &base.primary,
                base.primary_enabled,
                base.action,
                "Install failed: HTTP 404",
                "danger",
                Some(("Repair", HomeAction::Repair))
            )
        );
        assert_eq!(
            shown(&installed_client_view(
                base.clone(),
                None,
                None,
                false,
                english
            )),
            shown(&base)
        );
        let unchecked = installed_client_view(base.clone(), None, None, true, english);
        assert_eq!(
            shown(&unchecked),
            row(
                &base.primary,
                base.primary_enabled,
                base.action,
                "Could not check for updates",
                "muted",
                None
            )
        );
        let newer = newer_launcher_view(base.clone(), english);
        assert_eq!(
            shown(&newer),
            row(
                "Play offline",
                base.primary_enabled,
                HomeAction::Primary,
                "A newer launcher is needed",
                "danger",
                None
            )
        );
        assert!(!newer.ready);
        assert_eq!(newer.style, "play");
        let waiting = checking_before_play_view(base.clone(), english);
        assert_eq!(
            shown(&waiting),
            row(
                "Checking…",
                false,
                HomeAction::Primary,
                "Checking for updates…",
                "muted",
                None
            )
        );
        assert!(waiting.spinner);
        assert_eq!(
            shown(&installed_client_view(
                base.clone(),
                Some("2026.11.1"),
                None,
                false,
                english
            )),
            shown(&update)
        );
        let missing = not_installed_view(base.clone(), "Generals", english);
        assert_eq!(
            (
                missing.primary.as_str(),
                missing.primary_enabled,
                missing.tone
            ),
            ("Not installed", false, "tan")
        );
        let unavailable = not_available_view(base, "Generals", true, english);
        assert_eq!(
            unavailable.line,
            "Generals Online for Generals has no release on this channel. It is available on the Test channel."
        );
        assert!(!unavailable.primary_enabled && unavailable.link.is_none());
    }

    #[test]
    fn the_status_list_is_pending_until_the_folder_is_read() {
        let view = home_view(&online_page(), &HomeFacts::default(), Language::English);
        assert_eq!(view.anticheat, status_value("Checking…", false));
        assert_eq!(view.patch, status_value("Checking…", false));
        assert_eq!(view.runtime, status_value("Installed", false));
    }

    /// Every combination of the inputs, in every language: one button, one line that is never
    /// empty, a known tone, and nothing that offers a step while the game starts.
    #[test]
    fn every_home_state_has_one_line_and_a_known_tone() {
        let updates = [
            Update::Idle,
            Update::Checking,
            Update::UpToDate,
            Update::ServiceUnavailable,
            Update::Available(offer(false)),
            Update::Downloading {
                offer: offer(true),
                received: 0,
                total: 0,
            },
            Update::Verifying(offer(false)),
            Update::WaitingForPermission(offer(false)),
            Update::Applying(None),
            Update::Failed {
                offer: None,
                message: "Access denied.".into(),
                stage: FailureStage::Prepare,
                restored: false,
            },
            Update::RecoveryNeeded,
            Update::Installing(Some(offer(false))),
            Update::OtherUpdateRunning,
            Update::JournalUnusable,
        ];
        let runtimes = [
            RuntimeState::Unknown,
            RuntimeState::Ready,
            RuntimeState::Needed {
                outdated: true,
                failure: Some("Runtime setup failed (exit code 1603)".into()),
            },
            RuntimeState::Installing {
                stage: RuntimeStage::Downloading {
                    received: 1,
                    total: 2,
                },
                action: crate::vcruntime::RuntimeAction::Install,
                outdated: false,
            },
        ];
        let mut homes = vec![None, Some(healthy_home())];
        for mutate in [
            (|h: &mut Home| h.eac_launcher.as_mut().unwrap().present = false) as fn(&mut Home),
            |h| h.anticheat_available = false,
            |h| h.patch = PatchStatus::Unrecognized,
        ] {
            let mut home = healthy_home();
            mutate(&mut home);
            homes.push(Some(home));
        }
        let services = [
            None,
            Some(EacStatus::Installed),
            Some(EacStatus::NotInstalled),
            Some(EacStatus::RestartRequired {
                component: "Easy Anti-Cheat".into(),
            }),
        ];
        let errors = [
            None,
            Some(HomeError::anticheat(
                210,
                "Failed to execute the game process.",
            )),
            Some(HomeError::channel(&"denied", Language::English)),
        ];
        let mut combinations = 0;
        for language in Language::ALL {
            for network in [Network::Checking, Network::Online, Network::Unavailable] {
                for (game_running, starting) in
                    [(false, None), (true, None), (true, Some(Starting::Slow))]
                {
                    for update in &updates {
                        for runtime in &runtimes {
                            for home in &homes {
                                for service in &services {
                                    for error in &errors {
                                        let case = Case {
                                            page: MainPage {
                                                network,
                                                game_running,
                                                update: update.clone(),
                                                runtime: runtime.clone(),
                                                ..MainPage::default()
                                            },
                                            home: home.clone(),
                                            service: service.clone(),
                                            error: error.clone(),
                                            starting,
                                            ..Case::new()
                                        };
                                        let view = case.view(language);
                                        combinations += 1;
                                        let at = || {
                                            format!(
                                                "{language:?} {network:?} running={game_running} {starting:?} {update:?} {runtime:?} {home:?} {service:?} {error:?}"
                                            )
                                        };
                                        assert!(!view.primary.is_empty(), "{}", at());
                                        assert!(!view.line.is_empty(), "{}", at());
                                        assert!(
                                            ["muted", "tan", "danger"].contains(&view.tone),
                                            "{}",
                                            at()
                                        );
                                        if let Some(link) = &view.link {
                                            assert!(!link.label.is_empty(), "{}", at());
                                        }
                                        if starting.is_some() {
                                            assert!(
                                                view.spinner
                                                    && !view.primary_enabled
                                                    && view.link.is_none(),
                                                "{}",
                                                at()
                                            );
                                        }
                                        if game_running {
                                            assert_ne!(view.tone, "danger", "{}", at());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(combinations > 10_000, "{combinations}");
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

    // ---- Visual C++ runtime -----------------------------------------------------------------

    fn version() -> crate::vcruntime::RuntimeVersion {
        crate::vcruntime::RuntimeVersion::new(14, 51, 36247)
    }

    #[test]
    fn the_troubleshooting_runtime_row_covers_every_status_in_both_languages() {
        let present = RuntimeStatus::Present { version: version() };
        let outdated = RuntimeStatus::Outdated {
            version: crate::vcruntime::RuntimeVersion::new(14, 30, 1),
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
        assert_eq!(
            runtime_action(Some(&present), false, Language::English),
            ("Repair", true)
        );
        assert_eq!(
            runtime_action(Some(&RuntimeStatus::Missing), false, Language::German),
            ("Installieren", true)
        );
        assert_eq!(
            runtime_action(
                Some(&RuntimeStatus::Outdated { version: version() }),
                false,
                Language::English
            ),
            ("Install", true)
        );
        assert!(!runtime_action(None, false, Language::English).1);
        assert!(!runtime_action(Some(&present), true, Language::English).1);
    }

    #[test]
    fn runtime_errors_and_reports_are_readable() {
        use crate::vcruntime::RuntimeReport;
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
}
