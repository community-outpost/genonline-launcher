use super::{
    diagnostics::eac_action,
    errors::launch_error_text,
    home_status::{
        Anticheat, HomeError, HomeFacts, LaunchFix, STOPPED_FOR, StatusValue, anticheat_health,
        anticheat_value, patch_value, runtime_value,
    },
    labels::{format_mb, play_label, play_offline_label, restart_notice},
    runtime::runtime_busy_label,
};
use crate::{
    game::{
        launch::{LaunchError, RetailGame},
        version::{self, PatchStatus},
    },
    launcher::main_page::{
        LauncherUpdate, MainPage, Network, Primary, RuntimeStage, RuntimeState, Secondary,
    },
    text::i18n::Language,
    tr,
};

/// What a click on the home's button or on the link at the end of its line does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeAction {
    /// The page's primary step, such as Play, Update, Restore or a new client install.
    Primary,
    /// Start the game whatever the button offers ("Play anyway").
    Play,
    /// Reinstall the current release (Options > Troubleshooting > Repair installation).
    Repair,
    InstallAnticheat,
    /// Update the installed new client to the release of its channel.
    UpdateClient,
    /// The page's secondary step: Play offline, Play anyway, or Cancel a download.
    Secondary,
    RetryNetwork,
    /// Ask before ending the game.
    Stop,
    /// End the game (the question was answered).
    StopNow,
    /// Leave the game running (the question was answered).
    KeepPlaying,
}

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
    /// The module is current. The game starts and loads it (its log).
    Loading,
    /// About 20 s without a window.
    Slow,
}

/// The home's one status place: the button always shows the next step, and a problem turns it into its fix.
/// Built by [`home_view`].
#[derive(Clone, Debug, PartialEq)]
pub struct HomeView {
    pub anticheat: StatusValue,
    pub patch: StatusValue,
    pub runtime: StatusValue,
    /// The button label (the UI writes it in capitals).
    pub primary: String,
    pub primary_enabled: bool,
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

pub(super) fn download_fraction(received: u64, total: u64) -> (f64, u32) {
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

/// Shows "Starting the download…" until the total size is known.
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
pub(super) fn fraction_f32(received: u64, total: u64) -> f32 {
    download_fraction(received, total).0 as f32
}

fn primary_label(page: &MainPage, primary: Primary, language: Language) -> String {
    match primary {
        Primary::Play => play_label(language).to_owned(),
        Primary::PlayOffline => play_offline_label(language).to_owned(),
        Primary::InstallRuntime => tr!(language, "Install game runtime").to_owned(),
        Primary::Busy if page.runtime.installing() => runtime_busy_label(&page.runtime, language),
        Primary::Busy => tr!(language, "Installing…").to_owned(),
    }
}

/// The game's name for the lines that name it. Zero Hour is used when the caller did not say.
fn game_name<'a>(facts: &HomeFacts<'a>) -> &'a str {
    if facts.game.is_empty() {
        "Zero Hour"
    } else {
        facts.game
    }
}

fn secondary_link(page: &MainPage, language: Language) -> Option<HomeLink> {
    let (secondary, enabled) = page.secondary();
    let label = match secondary {
        Secondary::None => return None,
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

/// The runtime, while it owns the button. `Err` when it does not.
fn update_view(page: &MainPage, view: HomeView, language: Language) -> Result<HomeView, HomeView> {
    match &page.runtime {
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
    }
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

/// The state to button, line, tone and link mapping of the home, where the first condition that applies wins.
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
            LaunchFix::Restart | LaunchFix::Folder | LaunchFix::Mod => view.no_link(),
        }
    };
    // The update checks after a game ends do not replace its outcome, so a failed start or a stop stays on the line.
    let checking = page.launcher == LauncherUpdate::Checking;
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
    if let Some(home) = facts.installation.filter(|home| {
        home.patch_pack_repair
            || version::community_patch_repair_recommended(&home.patch, home.patch_enabled)
    }) {
        let line = match home.patch {
            PatchStatus::Unrecognized if !home.patch_pack_repair => {
                tr!(
                    language,
                    "The community patch file is not a published release"
                )
            }
            _ => tr!(language, "Community patch needs repair"),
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
    // The game version dropdown over Play names the channel and release.
    let mut view = view.line("muted", tr!(language, "Ready to play"));
    if let Some(game) = facts.other_running {
        view.line = format!(
            "{} · {}",
            view.line,
            tr!(language, "{game} is also running", game)
        );
    }
    view.ready = true;
    view
}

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

pub fn locate_generals_view(view: HomeView, language: Language) -> HomeView {
    HomeView {
        progress: None,
        spinner: false,
        ready: false,
        ..view
    }
    .button(tr!(language, "Locate Generals"), true, HomeAction::Primary)
    .line(
        "tan",
        tr!(
            language,
            "Generals Online for Generals needs the Command & Conquer Generals base game, and its folder is not set."
        ),
    )
    .no_link()
}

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

/// A running game holds Install off, since the install refuses while the game runs.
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

/// A failed update check shows a quiet line and never holds Play.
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

/// The launcher update banner offers the update, and the game starts only offline until then.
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

/// Play checks and repairs the active mods first, and `line` says what it does now.
pub fn checking_mods_view(
    view: HomeView,
    line: &str,
    done: u64,
    total: u64,
    language: Language,
) -> HomeView {
    installing_view(view, done, total, false, language)
        .button(tr!(language, "Checking…"), false, HomeAction::Primary)
        .line("muted", line)
}

/// `then_play`: a Play press started this update, so the game starts when it is done.
pub fn installing_view(
    view: HomeView,
    done: u64,
    total: u64,
    then_play: bool,
    language: Language,
) -> HomeView {
    let label = if then_play {
        tr!(language, "Update & play")
    } else {
        tr!(language, "Installing…")
    };
    HomeView {
        spinner: false,
        ready: false,
        ..view
    }
    .button(label, false, HomeAction::Primary)
    .line("muted", download_detail(done, total, language))
    .progress(fraction_f32(done, total))
    .link(HomeAction::Secondary, tr!(language, "Cancel"), true)
}

#[cfg(test)]
mod tests;
