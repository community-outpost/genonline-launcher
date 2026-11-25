//! Localised strings the Rust side produces. Static UI copy lives in the
//! Slint files; this is only text that depends on runtime values or errors.

use crate::{
    app_state::{
        AntiCheat, CommonFixes, FolderSource, Game, Home, ReadyItem, ReadyStep, Validation,
    },
    detect::Origin,
    eac::{EacError, EacStatus},
    i18n::Language,
    install::{Finished, LineState},
    main_page::{
        FailureStage, LauncherStage, LauncherUpdate, MainPage, Network, Offer, Primary,
        RuntimeStage, RuntimeState, Secondary, Update, View,
    },
    process::LaunchError,
    selfupdate::Notice,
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

pub fn save_failed_text(error: &std::io::Error, language: Language) -> String {
    let summary = tr!(language, "Could not save your setup");
    format!("{summary}: {error}")
}

pub fn launch_error_text(error: &LaunchError, language: Language) -> String {
    match error {
        LaunchError::ExecutableMissing(name) => tr!(
            language,
            "{name} was not found in the game folder. Game updates are not part of this build yet.",
            name
        ),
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
pub fn launcher_update_notice(notice: &Notice, language: Language) -> String {
    match notice {
        Notice::None => String::new(),
        Notice::Available(v) => tr!(
            language,
            "Launcher update {version} available · Restart to update",
            version = v.short()
        ),
        Notice::Downloading { version, percent } => tr!(
            language,
            "Downloading launcher update {version} · {percent}%",
            version = version.short(),
            percent
        ),
        Notice::Verifying(v) => tr!(
            language,
            "Checking launcher update {version}…",
            version = v.short()
        ),
        Notice::Starting(_) => tr!(language, "Restarting to update the launcher…").to_owned(),
        Notice::Failed(_) => tr!(language, "Launcher update failed · Try again").to_owned(),
    }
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

/// A failure the home reports until the next successful launch (shown in the notice area).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeError {
    /// The game did not start: the play bar says "Launch failed" instead of "Ready to play".
    pub launch: bool,
    pub title: String,
    pub body: String,
}

impl HomeError {
    pub fn launch(error: &LaunchError, language: Language) -> Self {
        Self {
            launch: true,
            title: tr!(language, "Could not start the game").to_owned(),
            body: launch_error_text(error, language),
        }
    }

    pub fn channel(error: &dyn std::fmt::Display, language: Language) -> Self {
        Self {
            launch: false,
            title: tr!(language, "Could not save the client channel").to_owned(),
            body: error.to_string(),
        }
    }
}

/// What the home knows besides the page state machine: the game folder (once read), the
/// anti-cheat service check (`None` while it runs) and the last failure.
#[derive(Clone, Copy, Debug, Default)]
pub struct HomeFacts<'a> {
    pub installation: Option<&'a Home>,
    pub eac_service: Option<&'a EacStatus>,
    /// The anti-cheat setup is running (its button is busy).
    pub eac_busy: bool,
    /// Why the last anti-cheat install or repair failed. Play stays off until it succeeds.
    pub eac_error: Option<&'a str>,
    pub error: Option<&'a HomeError>,
}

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
    if !home.anticheat_available {
        return Anticheat::FilesMissing;
    }
    if let Some(file) = home.eac_launcher.as_ref().filter(|file| !file.present) {
        return Anticheat::LauncherMissing(file.name.as_str());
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

/// What the button of a notice does. The home performs the same action as the control it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeAction {
    /// The primary button of the play bar (Retry update, Restore, Install game runtime).
    Primary,
    /// Start the game again.
    RetryLaunch,
    /// Reinstall the current release (Options > Troubleshooting > Repair installation).
    Repair,
    /// Install the Easy Anti-Cheat service.
    InstallAnticheat,
    /// Update the installed new client to the release of its channel.
    UpdateClient,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeButton {
    pub action: NoticeAction,
    pub label: String,
    pub enabled: bool,
}

/// The one message of the notice area: what happened, in as many lines as it needs, and at most
/// one button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeNotice {
    /// `muted` | `tan` | `danger`.
    pub tone: &'static str,
    /// `info` or `alert` (see `ui/components/icon.slint`).
    pub icon: &'static str,
    pub title: String,
    /// Empty when the title says it all.
    pub body: String,
    pub action: Option<NoticeButton>,
}

/// Everything the home shows for the page state: the three status values, the update state at the
/// end of the play bar, the play button and the notice area. Built by [`home_view`].
#[derive(Clone, Debug, PartialEq)]
pub struct HomeView {
    pub anticheat: StatusValue,
    pub patch: StatusValue,
    pub runtime: StatusValue,
    /// The bold title at the end of the play bar: the update state ("Update available · 179.2 MB",
    /// "Downloading…", "Game running", "Offline"). It never contradicts the notice.
    pub bar_title: String,
    /// The progress detail under the title ("112.0 of 179.2 MB"); empty when there is none, and
    /// the secondary action shows there instead.
    pub bar_detail: String,
    /// The progress fill of the primary button, 0..=1, while downloading or installing.
    pub progress: Option<f32>,
    /// The primary button label (also the progress button label while busy).
    pub primary: String,
    pub primary_enabled: bool,
    /// The secondary action ("Play offline", "Cancel download"); empty when there is
    /// none.
    pub secondary: String,
    pub secondary_enabled: bool,
    /// The secondary action is "Cancel download": the progress button offers it on hover.
    pub cancel: bool,
    pub notice: Option<HomeNotice>,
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

/// The play bar's end column: title, progress detail and the fill of the primary button.
struct Bar {
    title: String,
    detail: String,
    progress: Option<f32>,
}

impl Bar {
    fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            detail: String::new(),
            progress: None,
        }
    }

    fn detail(mut self, detail: String) -> Self {
        self.detail = detail;
        self
    }

    fn progress(mut self, progress: f32) -> Self {
        self.progress = Some(progress);
        self
    }
}

fn notice(
    tone: &'static str,
    icon: &'static str,
    title: impl Into<String>,
    body: impl Into<String>,
    action: Option<NoticeButton>,
) -> HomeNotice {
    HomeNotice {
        tone,
        icon,
        title: title.into(),
        body: body.into(),
        action,
    }
}

/// The primary button label for the current state.
fn primary_label(page: &MainPage, primary: Primary, language: Language) -> String {
    let repair = page.update.offer().is_some_and(|o| o.repair);
    match primary {
        Primary::Play => play_label(language).to_owned(),
        Primary::PlayOffline => play_offline_label(language).to_owned(),
        // The helper starts the game after a successful update (`play_after`).
        Primary::Update => tr!(language, "Update and play").to_owned(),
        Primary::Retry => tr!(language, "Retry update").to_owned(),
        Primary::Restore => tr!(language, "Restore").to_owned(),
        Primary::RepairGame => tr!(language, "Repair the game").to_owned(),
        Primary::InstallRuntime => tr!(language, "Install game runtime").to_owned(),
        Primary::UpdateLauncher => tr!(language, "Update launcher").to_owned(),
        Primary::RetryLauncher => tr!(language, "Retry launcher update").to_owned(),
        Primary::Busy => match &page.update {
            _ if page.game_running => running_label(language).to_owned(),
            _ if matches!(page.launcher, LauncherUpdate::Updating { .. }) => {
                launcher_busy_label(&page.launcher, language)
            }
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

/// The title when nothing is being installed: never "Ready to play" next to a launch failure or a
/// launch that is known to fail.
fn ready_title(
    page: &MainPage,
    facts: &HomeFacts<'_>,
    health: Anticheat<'_>,
    language: Language,
) -> String {
    if facts.error.is_some_and(|error| error.launch) {
        return tr!(language, "Launch failed").to_owned();
    }
    match page.network {
        Network::Checking => tr!(language, "Checking network…").to_owned(),
        Network::Unavailable => tr!(language, "Offline").to_owned(),
        Network::Online if matches!(health, Anticheat::LauncherMissing(_)) => {
            tr!(language, "Can't launch").to_owned()
        }
        Network::Online => tr!(language, "Ready to play").to_owned(),
    }
}

/// The play bar while the launcher's own required update owns the home (LAUNCHER_LIFECYCLE §6);
/// `None` when the launcher is current and the game's states apply.
fn launcher_bar(
    page: &MainPage,
    primary_button: &dyn Fn() -> NoticeButton,
    language: Language,
) -> Option<(Bar, Option<HomeNotice>)> {
    let failed = |version| launcher_update_notice(&Notice::Failed(version), language);
    Some(match &page.launcher {
        LauncherUpdate::Checking => (Bar::new(tr!(language, "Checking for updates…")), None),
        LauncherUpdate::Required(version) => (
            Bar::new(launcher_update_notice(
                &Notice::Available(*version),
                language,
            )),
            None,
        ),
        LauncherUpdate::Updating {
            stage: LauncherStage::Downloading { received, total },
            ..
        } => (
            Bar::new(tr!(language, "Downloading…"))
                .detail(download_detail(*received, *total, language))
                .progress(fraction_f32(*received, *total)),
            None,
        ),
        LauncherUpdate::Updating {
            stage: LauncherStage::Verifying,
            ..
        } => (Bar::new(tr!(language, "Verifying…")).progress(1.0), None),
        LauncherUpdate::Updating {
            stage: LauncherStage::Restarting,
            ..
        } => (
            Bar::new(tr!(language, "Restarting to update the launcher…")).progress(1.0),
            None,
        ),
        LauncherUpdate::Failed { version, message } => (
            Bar::new(failed(*version)),
            Some(notice(
                "danger",
                "alert",
                failed(*version),
                message.clone(),
                Some(primary_button()),
            )),
        ),
        LauncherUpdate::Idle | LauncherUpdate::UpToDate | LauncherUpdate::Unavailable => {
            return None;
        }
    })
}

fn runtime_bar(stage: RuntimeStage, language: Language) -> (Bar, Option<HomeNotice>) {
    match stage {
        RuntimeStage::Downloading { received, total } => (
            Bar::new(tr!(language, "Downloading…"))
                .detail(download_detail(received, total, language))
                .progress(fraction_f32(received, total)),
            Some(notice(
                "muted",
                "info",
                tr!(language, "Downloading the game runtime"),
                "",
                None,
            )),
        ),
        RuntimeStage::Verifying => (
            Bar::new(tr!(language, "Verifying game runtime")).progress(1.0),
            None,
        ),
        RuntimeStage::WaitingForPermission => (
            Bar::new(tr!(language, "Confirm the Windows prompt")).progress(1.0),
            Some(notice(
                "tan",
                "info",
                tr!(language, "Administrator permission installs the runtime"),
                "",
                None,
            )),
        ),
        RuntimeStage::Applying => (
            Bar::new(tr!(language, "Installing game runtime")).progress(1.0),
            Some(notice(
                "muted",
                "info",
                tr!(language, "The launcher restarts when it is done"),
                "",
                None,
            )),
        ),
    }
}

/// The notices that belong to no update or runtime step, most important first. None while an
/// installation runs (its buttons would have nothing to start).
fn standing_notice(
    page: &MainPage,
    facts: &HomeFacts<'_>,
    health: Anticheat<'_>,
    language: Language,
) -> Option<HomeNotice> {
    if page.busy() {
        return None;
    }
    let repair = || NoticeButton {
        action: NoticeAction::Repair,
        label: tr!(language, "Repair").to_owned(),
        enabled: page.options_enabled(),
    };
    if page.network == Network::Unavailable {
        return Some(notice(
            "tan",
            "alert",
            tr!(language, "Server unavailable"),
            tr!(
                language,
                "The server did not answer and the launcher retries automatically. Play offline starts the game without Easy Anti-Cheat."
            ),
            None,
        ));
    }
    match health {
        Anticheat::LauncherMissing(name) => {
            return Some(notice(
                "danger",
                "alert",
                tr!(language, "Anti-cheat launcher missing"),
                launch_error_text(&LaunchError::ExecutableMissing(name.to_owned()), language),
                Some(repair()),
            ));
        }
        Anticheat::FilesMissing => {
            return Some(notice(
                "tan",
                "alert",
                tr!(language, "Anti-cheat files missing"),
                tr!(
                    language,
                    "The Easy Anti-Cheat files are not in the game folder. Repairing the installation restores them."
                ),
                Some(repair()),
            ));
        }
        Anticheat::RestartRequired(component) => {
            return Some(notice(
                "tan",
                "alert",
                tr!(language, "Restart required"),
                restart_notice(component, language),
                None,
            ));
        }
        Anticheat::NotInstalled => {
            return Some(notice(
                "tan",
                "alert",
                tr!(language, "Easy Anti-Cheat is not installed"),
                tr!(
                    language,
                    "Online play needs the anti-cheat service. Installing it asks for administrator permission."
                ),
                {
                    let (label, enabled) = eac_action(facts.eac_service, facts.eac_busy, language);
                    Some(NoticeButton {
                        action: NoticeAction::InstallAnticheat,
                        label: label.to_owned(),
                        enabled: enabled && page.options_enabled(),
                    })
                },
            ));
        }
        Anticheat::Checking | Anticheat::Ready | Anticheat::Unknown => {}
    }
    if page.update == Update::ServiceUnavailable {
        return Some(notice(
            "tan",
            "alert",
            tr!(language, "Update service unavailable"),
            tr!(
                language,
                "You can still play. The launcher checks again after the game closes."
            ),
            None,
        ));
    }
    let home = facts.installation?;
    if !version::community_patch_repair_recommended(&home.patch, home.patch_enabled) {
        return None;
    }
    let body = match home.patch {
        PatchStatus::Unrecognized => tr!(
            language,
            "The Community Patch file is not a published release. Repairing the installation restores it."
        ),
        _ => tr!(
            language,
            "The Community Patch is missing. Repairing the installation restores it."
        ),
    };
    Some(notice(
        "tan",
        "alert",
        tr!(language, "Community Patch needs repair"),
        body,
        Some(repair()),
    ))
}

/// The state → (play bar title, play bar line, notice) mapping of the home, as one pure function.
///
/// * The play bar's end column only says what the update is doing (a title) and offers one thing
///   under it: the progress detail or the secondary action. Errors, explanations and health
///   facts are never in the bar.
/// * The notice area shows at most one message, the most important first: a launch failure, then
///   the step the update or the runtime is in, then offline, the anti-cheat, the update service
///   and the Community Patch.
/// * The bar title is "Ready to play" only when nothing contradicts it ([`ready_title`]).
///
/// The home of a game whose client is not installed: nothing to play or update, one notice that
/// says so. `view` is the page's own view, kept for the status values.
pub fn not_installed_view(view: HomeView, game: &str, language: Language) -> HomeView {
    HomeView {
        bar_title: String::new(),
        bar_detail: String::new(),
        progress: None,
        primary: tr!(language, "Not installed").to_owned(),
        primary_enabled: false,
        secondary: String::new(),
        secondary_enabled: false,
        cancel: false,
        notice: Some(HomeNotice {
            tone: "tan",
            icon: "alert",
            title: tr!(language, "Not installed").to_owned(),
            body: tr!(
                language,
                "Generals Online for {game} is not installed yet.",
                game
            ),
            action: None,
        }),
        ..view
    }
}

/// The home of a game that no feed offers on this channel and that is not installed: nothing to
/// install, one neutral notice, and where the game is available when the other channel offers it.
pub fn not_available_view(
    view: HomeView,
    game: &str,
    offered_on_test: bool,
    language: Language,
) -> HomeView {
    let body = if offered_on_test {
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
        bar_title: String::new(),
        bar_detail: String::new(),
        progress: None,
        primary: tr!(language, "Not available").to_owned(),
        primary_enabled: false,
        secondary: String::new(),
        secondary_enabled: false,
        cancel: false,
        notice: Some(HomeNotice {
            tone: "tan",
            icon: "info",
            title: tr!(language, "Not available").to_owned(),
            body,
            action: None,
        }),
        ..view
    }
}

/// The home of a game whose new client is not installed but can be: an Install button, or the
/// reason the last install failed.
pub fn installable_view(
    view: HomeView,
    game: &str,
    failure: Option<&str>,
    language: Language,
) -> HomeView {
    let notice = match failure {
        Some(reason) => HomeNotice {
            tone: "danger",
            icon: "alert",
            title: tr!(language, "Install failed").to_owned(),
            body: reason.to_owned(),
            action: None,
        },
        None => HomeNotice {
            tone: "tan",
            icon: "alert",
            title: tr!(language, "Not installed").to_owned(),
            body: tr!(
                language,
                "Generals Online for {game} is not installed yet.",
                game
            ),
            action: None,
        },
    };
    HomeView {
        bar_title: String::new(),
        bar_detail: String::new(),
        progress: None,
        primary: tr!(language, "Install").to_owned(),
        primary_enabled: true,
        secondary: String::new(),
        secondary_enabled: false,
        cancel: false,
        notice: Some(notice),
        ..view
    }
}

/// The home of an installed new client when its channel has a newer release (`release`) or the
/// last update failed (`failure`): a notice with an Update button. Play stays available.
pub fn update_view(
    view: HomeView,
    release: &str,
    failure: Option<&str>,
    language: Language,
) -> HomeView {
    let (tone, title, body) = match failure {
        Some(reason) => ("danger", tr!(language, "Update failed"), reason.to_owned()),
        None => (
            "tan",
            tr!(language, "Update available"),
            tr!(language, "Release {release} is ready to install.", release),
        ),
    };
    HomeView {
        notice: Some(HomeNotice {
            tone,
            icon: "alert",
            title: title.to_owned(),
            body,
            action: Some(NoticeButton {
                action: NoticeAction::UpdateClient,
                label: tr!(language, "Update").to_owned(),
                enabled: true,
            }),
        }),
        ..view
    }
}

/// The home while the new client of a game is installed: the progress and a Cancel.
pub fn installing_view(view: HomeView, done: u64, total: u64, language: Language) -> HomeView {
    HomeView {
        bar_title: tr!(language, "Installing…").to_owned(),
        bar_detail: download_detail(done, total, language),
        progress: Some(fraction_f32(done, total)),
        primary: tr!(language, "Installing…").to_owned(),
        primary_enabled: false,
        secondary: tr!(language, "Cancel download").to_owned(),
        secondary_enabled: true,
        cancel: true,
        notice: None,
        ..view
    }
}

/// The home view with the anti-cheat setup applied: while it runs Play is off and the bar says so,
/// and after a failure Play stays off with the error and a retry until the anti-cheat is ready.
pub fn home_view(page: &MainPage, facts: &HomeFacts<'_>, language: Language) -> HomeView {
    let mut view = base_home_view(page, facts, language);
    if page.game_running || view.cancel {
        return view;
    }
    if facts.eac_busy {
        view.bar_title = tr!(language, "Installing Easy Anti-Cheat…").to_owned();
        view.bar_detail = String::new();
        view.progress = None;
        view.primary_enabled = false;
        view.secondary_enabled = false;
    } else if let Some(message) = facts
        .eac_error
        .filter(|_| anticheat_health(facts) != Anticheat::Ready)
    {
        let (label, enabled) = eac_action(facts.eac_service, false, language);
        view.bar_title = tr!(language, "Easy Anti-Cheat could not be installed").to_owned();
        view.primary_enabled = false;
        view.notice = Some(notice(
            "danger",
            "alert",
            tr!(language, "Easy Anti-Cheat could not be installed"),
            message,
            Some(NoticeButton {
                action: NoticeAction::InstallAnticheat,
                label: label.to_owned(),
                enabled: enabled && page.options_enabled(),
            }),
        ));
    }
    view
}

fn base_home_view(page: &MainPage, facts: &HomeFacts<'_>, language: Language) -> HomeView {
    let (primary, primary_enabled) = page.primary();
    let (secondary, secondary_enabled) = page.secondary();
    let health = anticheat_health(facts);
    let primary_text = primary_label(page, primary, language);
    let primary_button = || NoticeButton {
        action: NoticeAction::Primary,
        label: primary_text.clone(),
        enabled: primary_enabled,
    };

    let (bar, state_notice) = if page.game_running {
        (Bar::new(running_label(language)), None)
    } else if let Some(launcher) = launcher_bar(page, &primary_button, language) {
        launcher
    } else {
        match &page.update {
            Update::Idle | Update::UpToDate | Update::ServiceUnavailable => match &page.runtime {
                RuntimeState::Needed { outdated, failure } => {
                    let title = if *outdated {
                        tr!(language, "Game runtime outdated")
                    } else {
                        tr!(language, "Game runtime missing")
                    };
                    let state_notice = match failure {
                        Some(message) => notice(
                            "danger",
                            "alert",
                            tr!(language, "The game runtime could not be installed"),
                            message.clone(),
                            Some(primary_button()),
                        ),
                        None => notice(
                            "tan",
                            "alert",
                            tr!(language, "Zero Hour needs the Microsoft Visual C++ runtime"),
                            tr!(language, "Installing it needs administrator permission."),
                            Some(primary_button()),
                        ),
                    };
                    (Bar::new(title), Some(state_notice))
                }
                RuntimeState::Installing { stage, .. } => runtime_bar(*stage, language),
                RuntimeState::Unknown | RuntimeState::Ready => {
                    (Bar::new(ready_title(page, facts, health, language)), None)
                }
            },
            Update::Checking => (Bar::new(tr!(language, "Checking for updates…")), None),
            Update::Available(offer) => (
                Bar::new(tr!(
                    language,
                    "Update available · {size} MB",
                    size = format_mb(offer.size, language)
                )),
                page.runtime_needed().then(|| {
                    notice(
                        "muted",
                        "info",
                        tr!(language, "Also installs the Microsoft Visual C++ runtime"),
                        "",
                        None,
                    )
                }),
            ),
            Update::Downloading {
                offer,
                received,
                total,
            } => (
                Bar::new(if offer.repair {
                    tr!(language, "Repairing…")
                } else {
                    tr!(language, "Downloading…")
                })
                .detail(download_detail(*received, *total, language))
                .progress(fraction_f32(*received, *total)),
                None,
            ),
            Update::Verifying(offer) => (
                Bar::new(tr!(
                    language,
                    "Verifying update{version}",
                    version = version_suffix(Some(offer))
                ))
                .progress(1.0),
                None,
            ),
            Update::WaitingForPermission(_) => (
                Bar::new(tr!(language, "Confirm the Windows prompt")).progress(1.0),
                Some(notice(
                    "tan",
                    "info",
                    tr!(language, "Administrator permission installs the update"),
                    "",
                    None,
                )),
            ),
            Update::Applying(_) => (
                Bar::new(tr!(language, "Installing update")).progress(1.0),
                Some(notice(
                    "muted",
                    "info",
                    tr!(language, "The launcher restarts when it is done"),
                    "",
                    None,
                )),
            ),
            // Applied by the launcher itself: no prompt and no restart.
            Update::Installing(_) => (
                Bar::new(tr!(language, "Installing update")).progress(1.0),
                Some(notice(
                    "muted",
                    "info",
                    tr!(language, "Keep the launcher open until it is done"),
                    "",
                    None,
                )),
            ),
            Update::OtherUpdateRunning => (
                Bar::new(tr!(language, "Another update is running")).progress(1.0),
                Some(notice(
                    "muted",
                    "info",
                    tr!(language, "Another update is being installed"),
                    tr!(
                        language,
                        "The launcher checks again every few seconds and continues when it is done."
                    ),
                    None,
                )),
            ),
            Update::Failed {
                message,
                stage,
                restored,
                ..
            } => {
                let title = match (stage, restored) {
                    (FailureStage::Prepare, _) => {
                        tr!(language, "Update failed · nothing was changed")
                    }
                    (FailureStage::Install, true) => {
                        tr!(language, "Update failed · installation restored")
                    }
                    (FailureStage::Install, false) => tr!(language, "Update failed"),
                };
                let body = if message.is_empty() {
                    tr!(language, "An interrupted update was undone. Try again.").to_owned()
                } else {
                    message.clone()
                };
                (
                    Bar::new(tr!(language, "Update failed")),
                    Some(notice(
                        "danger",
                        "alert",
                        title,
                        body,
                        Some(primary_button()),
                    )),
                )
            }
            Update::RecoveryNeeded => (
                Bar::new(tr!(language, "An update was interrupted")),
                Some(notice(
                    "tan",
                    "alert",
                    tr!(language, "Restore your installation before playing online"),
                    "",
                    Some(primary_button()),
                )),
            ),
            Update::JournalUnusable => (
                Bar::new(tr!(language, "An update was interrupted")),
                Some(notice(
                    "danger",
                    "alert",
                    tr!(language, "The interrupted update cannot be undone"),
                    tr!(
                        language,
                        "Its record is unusable. Repair the game reinstalls the current release; the record is kept next to the game."
                    ),
                    Some(primary_button()),
                )),
            ),
        }
    };

    // A launch failure comes first; nothing is reported over a running game.
    let error_notice = facts
        .error
        .filter(|_| !page.game_running && !page.busy())
        .map(|error| {
            let retry = error.launch.then(|| NoticeButton {
                action: NoticeAction::RetryLaunch,
                label: tr!(language, "Retry").to_owned(),
                enabled: page.can_play(),
            });
            notice(
                if error.launch { "danger" } else { "tan" },
                "alert",
                &error.title,
                &error.body,
                retry,
            )
        });
    let shown = if page.game_running {
        None
    } else {
        error_notice
            .or(state_notice)
            .or_else(|| standing_notice(page, facts, health, language))
    };

    HomeView {
        anticheat: anticheat_value(health, language),
        patch: patch_value(facts.installation, language),
        runtime: runtime_value(page, language),
        bar_title: bar.title,
        bar_detail: bar.detail,
        progress: bar.progress,
        primary: primary_text,
        primary_enabled,
        secondary: match secondary {
            Secondary::None => String::new(),
            Secondary::PlayOffline => tr!(language, "Play offline").to_owned(),
            Secondary::Cancel => tr!(language, "Cancel download").to_owned(),
            Secondary::PlayAnyway => tr!(language, "Play anyway").to_owned(),
        },
        secondary_enabled,
        cancel: secondary == Secondary::Cancel,
        notice: shown,
    }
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
        EacError::GameRunning => tr!(language, "Close Zero Hour before changing Easy Anti-Cheat.")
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

/// The busy primary button while the launcher updates itself.
fn launcher_busy_label(state: &LauncherUpdate, language: Language) -> String {
    match state {
        LauncherUpdate::Updating {
            stage: LauncherStage::Downloading { received, total },
            ..
        } => {
            let (_, percent) = download_fraction(*received, *total);
            tr!(language, "Downloading · {percent}%", percent)
        }
        LauncherUpdate::Updating {
            stage: LauncherStage::Verifying,
            ..
        } => tr!(language, "Verifying…").to_owned(),
        _ => tr!(language, "Restarting to update the launcher…").to_owned(),
    }
}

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
            "Close Zero Hour before installing the game runtime."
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

    #[test]
    fn launcher_update_notice_in_both_languages() {
        use crate::selfupdate::Version;
        let v = Version([1, 0, 14, 0]);
        assert_eq!(launcher_update_notice(&Notice::None, Language::German), "");
        assert_eq!(
            launcher_update_notice(&Notice::Available(v), Language::English),
            "Launcher update 1.0.14 available · Restart to update"
        );
        assert_eq!(
            launcher_update_notice(&Notice::Available(v), Language::German),
            "Launcher-Update 1.0.14 verfügbar · Neu starten zum Aktualisieren"
        );
        let downloading = Notice::Downloading {
            version: v,
            percent: 42,
        };
        assert_eq!(
            launcher_update_notice(&downloading, Language::English),
            "Downloading launcher update 1.0.14 · 42%"
        );
        assert_eq!(
            launcher_update_notice(&downloading, Language::German),
            "Launcher-Update 1.0.14 wird geladen · 42 %"
        );
        for notice in [Notice::Verifying(v), Notice::Starting(v), Notice::Failed(v)] {
            let (en, de) = (
                launcher_update_notice(&notice, Language::English),
                launcher_update_notice(&notice, Language::German),
            );
            assert!(!en.is_empty() && !de.is_empty() && en != de, "{notice:?}");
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

    // ---- The launcher home: state -> (play bar, notice) ---------------------------------------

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

    #[test]
    fn the_launcher_update_owns_the_play_bar_and_never_says_ready() {
        use crate::{main_page::LauncherStage, selfupdate::Version};
        let version = Version([1, 0, 14, 0]);
        let with = |launcher: LauncherUpdate| {
            view_of(&MainPage {
                launcher,
                ..online_page()
            })
        };
        let view = with(LauncherUpdate::Updating {
            version,
            stage: LauncherStage::Downloading {
                received: 50,
                total: 100,
            },
        });
        assert_eq!(view.bar_title, "Downloading…");
        assert_eq!(view.progress, Some(0.5));
        assert_eq!(view.primary, "Downloading · 50%");
        assert!(!view.primary_enabled);
        let view = with(LauncherUpdate::Updating {
            version,
            stage: LauncherStage::Restarting,
        });
        assert_eq!(view.bar_title, "Restarting to update the launcher…");
        assert_eq!(
            with(LauncherUpdate::Checking).bar_title,
            "Checking for updates…"
        );
        // A failure explains itself and offers the retry, never "Ready to play".
        let view = with(LauncherUpdate::Failed {
            version,
            message: "The downloaded launcher was rejected".into(),
        });
        assert_eq!(view.bar_title, "Launcher update failed · Try again");
        assert_eq!(view.primary, "Retry launcher update");
        let notice = view.notice.unwrap();
        assert_eq!(notice.tone, "danger");
        assert_eq!(notice.body, "The downloaded launcher was rejected");
        assert_eq!(notice.action.map(|a| a.action), Some(NoticeAction::Primary));
        // The failure is no dead end: the installed game starts through "Play anyway".
        assert_eq!(view.secondary, "Play anyway");
        assert!(view.secondary_enabled);
        // Up to date: the ordinary bar.
        assert_eq!(
            with(LauncherUpdate::UpToDate).bar_title,
            view_of(&online_page()).bar_title
        );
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
                eac_busy: false,
                eac_error: None,
                error: None,
            },
            Language::English,
        )
    }

    /// The home view of an online page while the anti-cheat setup is in the given state.
    fn setup_view(service: EacStatus, busy: bool, error: Option<&str>) -> HomeView {
        let home = healthy_home();
        home_view(
            &online_page(),
            &HomeFacts {
                installation: Some(&home),
                eac_service: Some(&service),
                eac_busy: busy,
                eac_error: error,
                error: None,
            },
            Language::English,
        )
    }

    #[test]
    fn play_waits_for_the_anticheat_setup_and_stays_off_after_it_failed() {
        // Before the setup runs, Play is not held back.
        let before = setup_view(EacStatus::NotInstalled, false, None);
        assert!(before.primary_enabled);
        // While it runs, Play and the secondary action are off and the bar says why.
        let running = setup_view(EacStatus::NotInstalled, true, None);
        assert!(!running.primary_enabled && !running.secondary_enabled);
        assert_eq!(running.bar_title, "Installing Easy Anti-Cheat…");
        assert_eq!(running.progress, None);
        // A failure keeps Play off, shows the error and offers the install again.
        let failed = setup_view(
            EacStatus::NotInstalled,
            false,
            Some("The setup was refused"),
        );
        assert!(!failed.primary_enabled);
        assert_eq!(failed.bar_title, "Easy Anti-Cheat could not be installed");
        let notice = failed.notice.unwrap();
        assert_eq!(
            (notice.tone, notice.body.as_str()),
            ("danger", "The setup was refused")
        );
        let retry = notice.action.unwrap();
        assert_eq!(
            (retry.action, retry.label.as_str(), retry.enabled),
            (NoticeAction::InstallAnticheat, "Install", true)
        );
        // A repair that failed leaves the service as it was, and Play stays off too.
        assert!(!setup_view(EacStatus::CheckFailed, false, Some("x")).primary_enabled);
        // Once the service is installed and verified, Play is free again, whatever the old error.
        let done = setup_view(EacStatus::Installed, false, Some("The setup was refused"));
        assert!(done.primary_enabled && done.notice.is_none());
        assert_eq!(done.bar_title, before_ready_title());
    }

    /// The bar title of a healthy online page.
    fn before_ready_title() -> String {
        view_of(&online_page()).bar_title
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
    fn a_game_no_feed_offers_says_not_available_and_names_the_channel_that_does() {
        let base = view_of(&MainPage::default());
        let on_live = not_available_view(base.clone(), "Generals", true, Language::English);
        assert_eq!(on_live.primary, "Not available");
        assert!(!on_live.primary_enabled && !on_live.secondary_enabled);
        let notice = on_live.notice.unwrap();
        assert_eq!(
            (notice.tone, notice.icon, notice.title.as_str()),
            ("tan", "info", "Not available")
        );
        assert_eq!(
            notice.body,
            "Generals Online for Generals has no release on this channel. It is available on the Test channel."
        );
        assert!(notice.action.is_none());
        // Where no other channel offers it, the hint is left out, and Not installed stays for the
        // games that can be installed.
        let alone = not_available_view(base.clone(), "Generals", false, Language::English);
        assert_eq!(
            alone.notice.unwrap().body,
            "Generals Online for Generals has no release on this channel."
        );
        let installable = installable_view(base, "Generals", None, Language::English);
        assert_eq!(installable.notice.unwrap().title, "Not installed");
    }

    #[test]
    fn an_installed_new_client_offers_an_update_and_keeps_play() {
        let base = view_of(&MainPage::default());
        let offer = update_view(base.clone(), "2026.11.1", None, Language::English);
        let notice = offer.notice.unwrap();
        assert_eq!(
            (notice.tone, notice.title.as_str()),
            ("tan", "Update available")
        );
        assert_eq!(notice.body, "Release 2026.11.1 is ready to install.");
        assert_eq!(notice.action.unwrap().action, NoticeAction::UpdateClient);
        assert_eq!(offer.primary, base.primary);
        assert_eq!(offer.primary_enabled, base.primary_enabled);

        let failed = update_view(base, "2026.11.1", Some("HTTP 404"), Language::English);
        let notice = failed.notice.unwrap();
        assert_eq!(
            (notice.tone, notice.title.as_str()),
            ("danger", "Update failed")
        );
        assert_eq!(notice.body, "HTTP 404");
    }

    #[test]
    fn a_game_without_its_new_client_offers_install_and_shows_its_progress_and_failure() {
        let base = view_of(&MainPage::default());
        let offer = installable_view(base.clone(), "Generals", None, Language::English);
        assert_eq!(
            (offer.primary.as_str(), offer.primary_enabled),
            ("Install", true)
        );
        assert_eq!(shown(&offer).unwrap().1, "Not installed");
        assert!(offer.progress.is_none() && !offer.cancel);

        let failed = installable_view(
            base.clone(),
            "Generals",
            Some("HTTP 404"),
            Language::English,
        );
        let (tone, title, _) = shown(&failed).unwrap();
        assert_eq!((tone, title), ("danger", "Install failed"));
        assert_eq!(failed.notice.unwrap().body, "HTTP 404");
        assert!(
            failed.primary_enabled,
            "a failed install can be tried again"
        );

        let running = installing_view(base, 3 * 1024 * 1024, 6 * 1024 * 1024, Language::English);
        assert_eq!(running.bar_title, "Installing…");
        assert_eq!(running.bar_detail, "3.0 of 6.0 MB");
        assert_eq!(running.progress, Some(0.5));
        assert!(!running.primary_enabled && running.cancel && running.secondary_enabled);
        assert!(running.notice.is_none());
    }

    /// `(tone, title, action)` of a view's notice, for the table below.
    fn shown(view: &HomeView) -> Option<(&'static str, &str, Option<NoticeAction>)> {
        view.notice.as_ref().map(|n| {
            (
                n.tone,
                n.title.as_str(),
                n.action.as_ref().map(|a| a.action),
            )
        })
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
                eac_busy: false,
                eac_error: None,
                error: None,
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
        // The built-in provider has no service to check, and a game folder not read yet is pending.
        let builtin: &dyn Fn(&mut Home) = &|home| {
            home.anticheat_provider = "goanticheat".into();
            home.eac_launcher = None;
        };
        assert_eq!(check(builtin, None), "Ready");
        let facts = HomeFacts::default();
        assert_eq!(anticheat_health(&facts), Anticheat::Checking);
    }

    #[test]
    fn the_home_states_map_to_a_bar_a_line_and_a_notice() {
        let user = |view: &HomeView| (view.bar_title.clone(), view.bar_detail.clone());
        let table = |page: &MainPage| {
            let view = view_of(page);
            let (title, detail) = user(&view);
            (
                title,
                detail,
                view.secondary.clone(),
                shown(&view).map(|(t, n, a)| (t, n.to_owned(), a)),
            )
        };
        let with_update = |update: Update| MainPage {
            update,
            ..online_page()
        };

        // Ready: a quiet bar and nothing to say.
        assert_eq!(
            table(&online_page()),
            ("Ready to play".into(), String::new(), String::new(), None)
        );
        // The network.
        let mut page = online_page();
        page.network = Network::Checking;
        assert_eq!(table(&page).0, "Checking network…");
        assert_eq!(table(&page).3, None);
        page.network = Network::Unavailable;
        let (title, _, _, notice) = table(&page);
        assert_eq!(title, "Offline");
        assert_eq!(
            notice.map(|n| (n.0, n.1)),
            Some(("tan", "Server unavailable".to_owned()))
        );
        // The game runs: nothing but the title.
        let mut page = online_page();
        page.game_running = true;
        assert_eq!(table(&page).0, "Game running");
        assert_eq!(table(&page).3, None);

        // The update steps.
        assert_eq!(
            table(&with_update(Update::Checking)).0,
            "Checking for updates…"
        );
        let available = table(&with_update(Update::Available(offer(false))));
        assert_eq!(available.0, "Update available · 179.2 MB");
        // Updates are mandatory while online: no way around the offer.
        assert_eq!(available.2, "");
        assert_eq!(available.3, None);
        let mut unreachable = with_update(Update::Available(offer(false)));
        unreachable.network = Network::Unavailable;
        assert_eq!(table(&unreachable).2, "Play offline");
        let downloading = Update::Downloading {
            offer: offer(false),
            received: 116_391_936,
            total: 187_904_819,
        };
        let downloading = table(&with_update(downloading));
        assert_eq!(
            (
                downloading.0.as_str(),
                downloading.1.as_str(),
                downloading.2.as_str()
            ),
            ("Downloading…", "111.0 of 179.2 MB", "Cancel download")
        );
        assert_eq!(downloading.3, None);
        let repairing = Update::Downloading {
            offer: offer(true),
            received: 0,
            total: 0,
        };
        let repairing = table(&with_update(repairing));
        assert_eq!(
            (repairing.0.as_str(), repairing.1.as_str()),
            ("Repairing…", "Starting the download…")
        );
        let verifying = table(&with_update(Update::Verifying(offer(false))));
        assert_eq!(
            (
                verifying.0.as_str(),
                verifying.1.as_str(),
                verifying.2.as_str()
            ),
            ("Verifying update 240214", "", "Cancel download")
        );
        let permission = table(&with_update(Update::WaitingForPermission(offer(false))));
        assert_eq!(permission.0, "Confirm the Windows prompt");
        assert_eq!(
            permission.3,
            Some((
                "tan",
                "Administrator permission installs the update".to_owned(),
                None
            ))
        );
        let applying = table(&with_update(Update::Applying(Some(offer(false)))));
        assert_eq!(applying.0, "Installing update");
        assert_eq!(
            applying.3,
            Some((
                "muted",
                "The launcher restarts when it is done".to_owned(),
                None
            ))
        );

        // Failures: the bar names the state, the notice holds the message and the way out.
        for (stage, restored, title) in [
            (
                FailureStage::Prepare,
                false,
                "Update failed · nothing was changed",
            ),
            (
                FailureStage::Install,
                true,
                "Update failed · installation restored",
            ),
            (FailureStage::Install, false, "Update failed"),
        ] {
            let failed = Update::Failed {
                offer: Some(offer(false)),
                message: "Access to GeneralsOnlineZH_60.exe was denied.".into(),
                stage,
                restored,
            };
            let page = with_update(failed);
            let view = view_of(&page);
            assert_eq!(view.bar_title, "Update failed");
            assert_eq!(view.secondary, "");
            let notice = view.notice.unwrap();
            assert_eq!((notice.tone, notice.title.as_str()), ("danger", title));
            assert_eq!(notice.body, "Access to GeneralsOnlineZH_60.exe was denied.");
            let action = notice.action.unwrap();
            assert_eq!(
                (action.action, action.label.as_str(), action.enabled),
                (NoticeAction::Primary, "Retry update", true)
            );
        }
        let undone = with_update(Update::Failed {
            offer: None,
            message: String::new(),
            stage: FailureStage::Install,
            restored: true,
        });
        assert_eq!(
            view_of(&undone).notice.unwrap().body,
            "An interrupted update was undone. Try again."
        );
        let recovery = view_of(&with_update(Update::RecoveryNeeded));
        assert_eq!(recovery.bar_title, "An update was interrupted");
        assert_eq!(recovery.secondary, "Play anyway");
        let notice = recovery.notice.unwrap();
        assert_eq!(
            (notice.tone, notice.title.as_str(), notice.body.as_str()),
            ("tan", "Restore your installation before playing online", "")
        );
        assert_eq!(notice.action.unwrap().label, "Restore");

        // No dead ends (audit slice 2): an unusable journal offers a repair, another update's
        // lock says so, and the launcher's own apply never mentions a restart.
        let unusable = view_of(&with_update(Update::JournalUnusable));
        assert_eq!(unusable.primary, "Repair the game");
        assert_eq!(unusable.secondary, "Play anyway");
        let notice = unusable.notice.unwrap();
        assert_eq!(notice.title, "The interrupted update cannot be undone");
        assert_eq!(notice.action.unwrap().label, "Repair the game");
        let other = view_of(&with_update(Update::OtherUpdateRunning));
        assert_eq!(other.bar_title, "Another update is running");
        assert_eq!(
            other.notice.unwrap().title,
            "Another update is being installed"
        );
        assert!(!other.primary_enabled);
        let here = view_of(&with_update(Update::Installing(Some(offer(false)))));
        assert_eq!(here.bar_title, "Installing update");
        assert_eq!(
            here.notice.unwrap().title,
            "Keep the launcher open until it is done"
        );

        // The update service is down while the network is fine: play stays available.
        let down = table(&with_update(Update::ServiceUnavailable));
        assert_eq!(down.0, "Ready to play");
        assert_eq!(
            down.3,
            Some(("tan", "Update service unavailable".to_owned(), None))
        );
    }

    #[test]
    fn the_runtime_states_map_to_the_notice() {
        let page_of = |runtime| MainPage {
            runtime,
            ..online_page()
        };
        let missing = view_of(&page_of(RuntimeState::Needed {
            outdated: false,
            failure: None,
        }));
        assert_eq!(missing.bar_title, "Game runtime missing");
        assert_eq!(missing.runtime, status_value("Missing", true));
        assert_eq!(
            (missing.primary.as_str(), missing.primary_enabled),
            ("Install game runtime", true)
        );
        assert_eq!(missing.secondary, "Play anyway");
        let notice = missing.notice.unwrap();
        assert_eq!(
            (notice.tone, notice.title.as_str()),
            ("tan", "Zero Hour needs the Microsoft Visual C++ runtime")
        );
        let action = notice.action.unwrap();
        assert_eq!(
            (action.action, action.label.as_str()),
            (NoticeAction::Primary, "Install game runtime")
        );
        let de = {
            let (home, service) = (healthy_home(), EacStatus::Installed);
            home_view(
                &page_of(RuntimeState::Needed {
                    outdated: false,
                    failure: None,
                }),
                &HomeFacts {
                    installation: Some(&home),
                    eac_service: Some(&service),
                    eac_busy: false,
                    eac_error: None,
                    error: None,
                },
                Language::German,
            )
        };
        assert_eq!(de.bar_title, "Spiel-Laufzeit fehlt");
        assert_eq!(de.primary, "Laufzeit installieren");
        assert_eq!(de.secondary, "Trotzdem spielen");
        assert!(de.notice.unwrap().title.starts_with("Zero Hour benötigt"));

        let outdated = view_of(&page_of(RuntimeState::Needed {
            outdated: true,
            failure: None,
        }));
        assert_eq!(outdated.bar_title, "Game runtime outdated");
        assert_eq!(outdated.runtime, status_value("Outdated", true));

        // A failed attempt is a red notice with the report and the way to try again.
        let failed = view_of(&page_of(RuntimeState::Needed {
            outdated: false,
            failure: Some("Runtime setup failed (exit code 1603)".into()),
        }));
        let notice = failed.notice.unwrap();
        assert_eq!(notice.tone, "danger");
        assert_eq!(notice.title, "The game runtime could not be installed");
        assert_eq!(notice.body, "Runtime setup failed (exit code 1603)");
        assert_eq!(notice.action.unwrap().label, "Install game runtime");

        // An update that includes the runtime says so (as a quiet note).
        let mut page = page_of(RuntimeState::Needed {
            outdated: false,
            failure: None,
        });
        page.update = Update::Available(offer(false));
        let view = view_of(&page);
        assert_eq!(view.primary, "Update and play");
        let notice = view.notice.unwrap();
        assert_eq!(
            (notice.tone, notice.title.as_str(), notice.action),
            (
                "muted",
                "Also installs the Microsoft Visual C++ runtime",
                None
            )
        );
        page.runtime = RuntimeState::Ready;
        assert_eq!(view_of(&page).notice, None);

        // A present runtime is "Installed"; before the first read it is "Checking…".
        assert_eq!(
            view_of(&online_page()).runtime,
            status_value("Installed", false)
        );
        assert_eq!(
            view_of(&page_of(RuntimeState::Unknown)).runtime,
            status_value("Checking…", false)
        );
    }

    #[test]
    fn the_runtime_installation_shows_its_stages() {
        let installing = |stage| MainPage {
            runtime: RuntimeState::Installing {
                stage,
                action: crate::vcruntime::RuntimeAction::Install,
                outdated: false,
            },
            ..online_page()
        };
        let download = view_of(&installing(RuntimeStage::Downloading {
            received: 3 * 1024 * 1024,
            total: 6 * 1024 * 1024,
        }));
        assert_eq!(download.primary, "Downloading · 50%");
        assert_eq!(
            (download.bar_title.as_str(), download.bar_detail.as_str()),
            ("Downloading…", "3.0 of 6.0 MB")
        );
        assert_eq!(download.progress, Some(0.5));
        assert!(!download.primary_enabled);
        assert!(download.cancel);
        assert_eq!(download.secondary, "Cancel download");
        assert_eq!(download.runtime, status_value("Installing…", false));
        assert_eq!(
            download.notice.unwrap().title,
            "Downloading the game runtime"
        );
        let (home, service) = (healthy_home(), EacStatus::Installed);
        let permission = home_view(
            &installing(RuntimeStage::WaitingForPermission),
            &HomeFacts {
                installation: Some(&home),
                eac_service: Some(&service),
                eac_busy: false,
                eac_error: None,
                error: None,
            },
            Language::German,
        );
        assert_eq!(permission.primary, "Warte auf Freigabe");
        assert_eq!(permission.bar_title, "Bestätige die Windows-Abfrage");
        assert!(permission.notice.unwrap().title.contains("Laufzeit"));
        let applying = view_of(&installing(RuntimeStage::Applying));
        assert_eq!(applying.bar_title, "Installing game runtime");
        assert_eq!(applying.primary, "Installing…");
        assert!(!applying.cancel);
        assert_eq!(applying.progress, Some(1.0));
        assert_eq!(
            view_of(&installing(RuntimeStage::Verifying)).bar_title,
            "Verifying game runtime"
        );
    }

    #[test]
    fn health_problems_are_notices_and_the_bar_never_says_ready_over_them() {
        let page = online_page();
        let check = |mutate: &dyn Fn(&mut Home), service: EacStatus, error: Option<&HomeError>| {
            let mut home = healthy_home();
            mutate(&mut home);
            let view = home_view(
                &page,
                &HomeFacts {
                    installation: Some(&home),
                    eac_service: Some(&service),
                    eac_busy: false,
                    eac_error: None,
                    error,
                },
                Language::English,
            );
            (
                view.anticheat,
                view.bar_title,
                view.notice
                    .map(|n| (n.tone, n.title, n.action.map(|a| (a.action, a.enabled)))),
            )
        };
        let keep: &dyn Fn(&mut Home) = &|_| {};

        // Problem 3: the service is installed but the launcher file is not there.
        let no_launcher: &dyn Fn(&mut Home) = &|home| {
            home.eac_launcher.as_mut().unwrap().present = false;
        };
        let (row, title, notice) = check(no_launcher, EacStatus::Installed, None);
        assert_eq!(row, status_value("Not installed", true));
        assert_eq!(title, "Can't launch");
        assert_eq!(
            notice,
            Some((
                "danger",
                "Anti-cheat launcher missing".to_owned(),
                Some((NoticeAction::Repair, true))
            ))
        );
        // The service is not installed: a warning with the install button.
        let (row, title, notice) = check(keep, EacStatus::NotInstalled, None);
        assert_eq!(row, status_value("Not installed", true));
        assert_eq!(title, "Ready to play");
        assert_eq!(
            notice,
            Some((
                "tan",
                "Easy Anti-Cheat is not installed".to_owned(),
                Some((NoticeAction::InstallAnticheat, true))
            ))
        );
        // A restart is pending.
        let (row, _, notice) = check(
            keep,
            EacStatus::RestartRequired {
                component: "Easy Anti-Cheat".into(),
            },
            None,
        );
        assert_eq!(row, status_value("Needs restart", true));
        assert_eq!(notice.map(|n| n.1), Some("Restart required".to_owned()));
        // The anti-cheat is healthy: "Ready", no notice.
        let (row, title, notice) = check(keep, EacStatus::Installed, None);
        assert_eq!(
            (row, title.as_str(), notice),
            (status_value("Ready", false), "Ready to play", None)
        );
        // The patch needs a repair: the row says so and the notice offers it.
        let patch_missing: &dyn Fn(&mut Home) = &|home| home.patch = PatchStatus::Missing;
        let (_, _, notice) = check(patch_missing, EacStatus::Installed, None);
        assert_eq!(
            notice,
            Some((
                "tan",
                "Community Patch needs repair".to_owned(),
                Some((NoticeAction::Repair, true))
            ))
        );

        // A launch failure wins every other notice, and the bar does not say "Ready to play".
        let error = HomeError::launch(
            &LaunchError::ExecutableMissing("EAC_LaunchGeneralsOnline.exe".into()),
            Language::English,
        );
        let (_, title, notice) = check(patch_missing, EacStatus::NotInstalled, Some(&error));
        assert_eq!(title, "Launch failed");
        let (tone, notice_title, action) = notice.unwrap();
        assert_eq!(
            (tone, notice_title.as_str()),
            ("danger", "Could not start the game")
        );
        assert_eq!(action, Some((NoticeAction::RetryLaunch, true)));
        // A failure that is not a launch failure keeps the bar's own title and has no retry.
        let channel = HomeError::channel(&"Access denied", Language::English);
        let (_, title, notice) = check(keep, EacStatus::Installed, Some(&channel));
        assert_eq!(title, "Ready to play");
        assert_eq!(
            notice,
            Some(("tan", "Could not save the client channel".to_owned(), None))
        );

        // Offline play does not need the launcher or the service: only the offline notice.
        let mut offline = online_page();
        offline.network = Network::Unavailable;
        let mut home = healthy_home();
        home.eac_launcher.as_mut().unwrap().present = false;
        let service = EacStatus::NotInstalled;
        let view = home_view(
            &offline,
            &HomeFacts {
                installation: Some(&home),
                eac_service: Some(&service),
                eac_busy: false,
                eac_error: None,
                error: None,
            },
            Language::English,
        );
        assert_eq!(view.bar_title, "Offline");
        assert_eq!(view.notice.unwrap().title, "Server unavailable");
        assert_eq!(view.primary, "Play offline");
    }

    #[test]
    fn the_status_list_is_pending_until_the_folder_is_read() {
        let view = home_view(&online_page(), &HomeFacts::default(), Language::English);
        assert_eq!(view.anticheat, status_value("Checking…", false));
        assert_eq!(view.patch, status_value("Checking…", false));
        assert_eq!(view.notice, None);
    }

    /// Every combination of the inputs, in every language: the bar and the notice never
    /// contradict each other, nothing is empty, and no message is in the bar.
    #[test]
    fn no_home_state_contradicts_itself() {
        let updates = [
            Update::Idle,
            Update::Checking,
            Update::UpToDate,
            Update::ServiceUnavailable,
            Update::Available(offer(false)),
            Update::Downloading {
                offer: offer(false),
                received: 1,
                total: 4,
            },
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
            Update::Failed {
                offer: None,
                message: String::new(),
                stage: FailureStage::Install,
                restored: true,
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
                outdated: false,
                failure: None,
            },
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
            RuntimeState::Installing {
                stage: RuntimeStage::Verifying,
                action: crate::vcruntime::RuntimeAction::Install,
                outdated: false,
            },
            RuntimeState::Installing {
                stage: RuntimeStage::WaitingForPermission,
                action: crate::vcruntime::RuntimeAction::Install,
                outdated: false,
            },
            RuntimeState::Installing {
                stage: RuntimeStage::Applying,
                action: crate::vcruntime::RuntimeAction::Repair,
                outdated: false,
            },
        ];
        let mut homes = vec![None, Some(healthy_home())];
        for mutate in [
            (|h: &mut Home| h.eac_launcher.as_mut().unwrap().present = false) as fn(&mut Home),
            |h| h.anticheat_available = false,
            |h| h.patch = PatchStatus::Missing,
            |h| h.patch = PatchStatus::Unrecognized,
            |h| h.patch = PatchStatus::VerificationUnavailable,
            |h| {
                h.anticheat_provider = "goanticheat".into();
                h.eac_launcher = None;
            },
        ] {
            let mut home = healthy_home();
            mutate(&mut home);
            homes.push(Some(home));
        }
        let services = [
            None,
            Some(EacStatus::Installed),
            Some(EacStatus::NotInstalled),
            Some(EacStatus::NotInstalledNoSetup),
            Some(EacStatus::RestartRequired {
                component: "Easy Anti-Cheat".into(),
            }),
            Some(EacStatus::CheckTimedOut),
        ];
        let errors = [
            None,
            Some(HomeError::launch(
                &LaunchError::ExecutableMissing("EAC_LaunchGeneralsOnline.exe".into()),
                Language::English,
            )),
            Some(HomeError::channel(&"denied", Language::English)),
        ];
        let mut combinations = 0;
        for language in Language::ALL {
            let ready = tr!(language, "Ready to play");
            for network in [Network::Checking, Network::Online, Network::Unavailable] {
                for game_running in [false, true] {
                    for update in &updates {
                        for runtime in &runtimes {
                            let page = MainPage {
                                network,
                                game_running,
                                update: update.clone(),
                                runtime: runtime.clone(),
                                ..MainPage::default()
                            };
                            for home in &homes {
                                for service in &services {
                                    for error in &errors {
                                        let view = home_view(
                                            &page,
                                            &HomeFacts {
                                                installation: home.as_ref(),
                                                eac_service: service.as_ref(),
                                                eac_busy: false,
                                                eac_error: None,
                                                error: error.as_ref(),
                                            },
                                            language,
                                        );
                                        combinations += 1;
                                        let at = || {
                                            format!(
                                                "{language:?} {network:?} running={game_running} {update:?} {runtime:?} {home:?} {service:?} {error:?}"
                                            )
                                        };
                                        assert!(!view.bar_title.is_empty(), "{}", at());
                                        assert!(
                                            view.bar_detail.is_empty() || view.progress.is_some(),
                                            "{}",
                                            at()
                                        );
                                        assert!(!view.anticheat.value.is_empty(), "{}", at());
                                        assert!(!view.patch.value.is_empty(), "{}", at());
                                        assert!(!view.runtime.value.is_empty(), "{}", at());
                                        let Some(notice) = &view.notice else { continue };
                                        assert!(!game_running, "{}", at());
                                        assert!(!notice.title.is_empty(), "{}", at());
                                        assert!(
                                            ["muted", "tan", "danger"].contains(&notice.tone),
                                            "{}",
                                            at()
                                        );
                                        assert!(
                                            ["info", "alert"].contains(&notice.icon),
                                            "{}",
                                            at()
                                        );
                                        if let Some(button) = &notice.action {
                                            assert!(!button.label.is_empty(), "{}", at());
                                        }
                                        // No message in the bar, and no "Ready to play" over a danger.
                                        if !notice.body.is_empty() {
                                            assert!(
                                                !view.bar_title.contains(&notice.body),
                                                "{}",
                                                at()
                                            );
                                            assert!(
                                                !view.bar_detail.contains(&notice.body),
                                                "{}",
                                                at()
                                            );
                                        }
                                        if notice.tone == "danger" {
                                            assert_ne!(view.bar_title, ready, "{}", at());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(combinations > 100_000, "{combinations}");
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
