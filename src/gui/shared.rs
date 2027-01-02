//! The state shared by every window handler and background job.

use super::{options_ui, prefs_ui, selfupdate_ui, steam_ui};
use genonline_launcher::{
    Session,
    anticheat::{
        eac::{EacService, EacStatus},
        eaclog,
    },
    delivery,
    game::{
        launch::{self, ProcessTable},
        paths::AppPaths,
    },
    launcher::{
        app_state::{self, GameMonitor, Home, LauncherState},
        install,
        main_page::{ClientUpdateCheck, MainPage},
    },
    online::api::StatsClient,
    platform::vcruntime::RuntimeStatus,
    settings::{config::UpdaterSettings, json::Channel},
    text,
    updater::{Cancel, UpdateClient, result},
};
use slint::{SharedString, Timer};
use std::{
    cell::RefCell,
    ffi::OsString,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
    time::{Instant, SystemTime},
};

pub(crate) struct Shared {
    pub(crate) paths: AppPaths,
    pub(crate) updater: UpdaterSettings,
    pub(crate) session: Session,
    pub(crate) game_args: Vec<OsString>,
    /// `--channel`, applied once when the launcher home first opens.
    pub(crate) start_channel: Option<Channel>,
    pub(crate) launcher: Option<LauncherState>,
    pub(crate) monitor: Arc<GameMonitor>,
    pub(crate) table: Arc<dyn ProcessTable>,
    /// Background work (HTTP, process polling, the Easy Anti-Cheat setup) runs here, and results
    /// come back through `slint::spawn_local`, so the UI thread never blocks.
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) stats: Option<Arc<StatsClient>>,
    /// The Test channel's statistics, `None` when the configuration names no Test endpoint.
    pub(crate) test_stats: Option<Arc<StatsClient>>,
    pub(crate) eac: Arc<EacService>,
    pub(crate) page: MainPage,
    /// Troubleshooting diagnostics and the Content & plugins tab.
    pub(crate) options: options_ui::OptionsState,
    /// Gameplay, Display, Audio and Social: the settings view-model.
    pub(crate) prefs: prefs_ui::PrefsState,
    /// What the home read from the game folder (`None` until the first read).
    pub(crate) home: Option<Home>,
    /// The last failure the home reports on its line (cleared by a successful launch).
    pub(crate) home_error: Option<text::HomeError>,
    /// The launch is starting (no game window yet): since when, and what the Easy Anti-Cheat
    /// bootstrapper's log said last.
    pub(crate) starting: Option<(SystemTime, Option<eaclog::Progress>)>,
    /// Stop was clicked once at this time: a second click within [`STOP_ASKS_FOR`] ends the game.
    pub(crate) stop_asked: Option<Instant>,
    /// The player ended the game with Stop now at this time (cleared by the next launch).
    pub(crate) stopped: Option<Instant>,
    /// Why the saved Generals folder was not used, shown under the folders in Options.
    pub(crate) generals_note: Option<String>,
    /// The other game, when a client of it runs: the page names it and still offers Play.
    pub(crate) other_running: Option<genonline_launcher::game::detect::Game>,
    /// The release of the client the home last read on the Live channel.
    pub(crate) live_release: Option<String>,
    /// The website's patch notes in `feed_language`, newest first, empty until they load.
    pub(crate) feed_notes: Vec<genonline_launcher::online::patch_notes_feed::Note>,
    pub(crate) feed_language: genonline_launcher::Language,
    /// `None` while the service check runs.
    pub(crate) eac_status: Option<EacStatus>,
    pub(crate) eac_busy: bool,
    /// Result line below the anti-cheat action: text and whether it is an error.
    pub(crate) eac_message: Option<(String, bool)>,
    /// The Visual C++ runtime row of Troubleshooting, which is `None` until the first registry read.
    pub(crate) runtime_status: Option<RuntimeStatus>,
    /// Result line below the runtime action: text and whether it is an error.
    pub(crate) runtime_message: Option<(String, bool)>,
    pub(crate) poll_in_flight: Arc<AtomicBool>,
    pub(crate) timers: Vec<Timer>,
    /// The HTTP client of the Easy Anti-Cheat setup and runtime downloads, and the running one's Cancel.
    pub(crate) updates: Option<Arc<UpdateClient>>,
    pub(crate) update_cancel: Option<Cancel>,
    /// The previous helper's report, shown once the home is entered.
    pub(crate) last_result: Option<result::UpdateResult>,
    /// The relaunch after a successful "Update and play": start the game as soon as the home
    /// has finished its checks and offers Play (`MainPage::auto_launch`).
    pub(crate) auto_launch: bool,
    /// `--play` set `auto_launch`, so an offline start asks first instead of starting at once.
    pub(crate) ask_offline: bool,
    /// The all-users repair dialog was opened by Play, so a successful repair starts the game.
    pub(crate) compat_then_play: bool,
    /// Live Play is fetching the community patch, and starts the game when it is in place.
    pub(crate) patch_fetching: bool,
    /// How long the game-running state has lasted (for the 10 s warning).
    pub(crate) open_watch: launch::OpenStateWatch,
    /// Launcher self-update: the release check and the update notice on the home.
    pub(crate) self_update: selfupdate_ui::SelfUpdateState,
    /// Setup's Install step: what the Install click does, the Installing screen's state, its
    /// Cancel, and how it ended (the Finished screen or what failed).
    pub(crate) install_plan: Option<install::Plan>,
    pub(crate) install: Option<install::Tracker>,
    pub(crate) install_cancel: Option<Cancel>,
    pub(crate) install_finished: Option<install::Finished>,
    pub(crate) install_error: String,
    /// The running install of a game's new client from the home or check of its active mods, or how
    /// the last install ended.
    pub(crate) game_install: Option<GameInstall>,
    /// The release the test channel offers for the installed new client of a game, when it is
    /// newer than the installed one.
    pub(crate) client_update: ClientUpdateCheck<delivery::Latest>,
    /// The running install was started for a Play click that waited: the game starts after it.
    pub(crate) play_after_install: bool,
    /// The release whose install was cancelled: it does not install by itself again.
    pub(crate) auto_skip: Option<String>,
    /// The folder the Generals Online client folder is being moved to and the game it moves, both
    /// games without one: Play and folder changes wait.
    pub(crate) client_move: Option<(String, Option<app_state::Game>)>,
    /// The Games step's download from Steam, `None` until its dialog first opens.
    pub(crate) steam: Option<steam_ui::SteamSession>,
}

impl Shared {
    /// The folder of the client exe Play runs, where the system looks for its own runtime files first.
    pub(crate) fn client_dir(&self) -> Option<std::path::PathBuf> {
        let exe = self.launcher.as_ref()?.play_client_exe(&self.paths);
        exe.parent().map(std::path::Path::to_path_buf)
    }

    /// The statistics of the channel the launcher plays: Test's own when the configuration has
    /// them, else Live's.
    pub(crate) fn channel_stats(&self) -> Option<Arc<StatsClient>> {
        let test = self
            .launcher
            .as_ref()
            .is_some_and(|launcher| launcher.delivery_channel() == Channel::Test);
        match (&self.test_stats, test) {
            (Some(client), true) => Some(client.clone()),
            _ => self.stats.clone(),
        }
    }
}

/// A client install, or the check of the active mods that Play waits for.
pub(crate) struct GameInstall {
    pub(super) game: app_state::Game,
    /// What the mod check does now. `None` for a client install.
    pub(super) mod_check: Option<String>,
    pub(super) running: bool,
    pub(super) done: u64,
    pub(super) total: u64,
    pub(super) cancel: Cancel,
    pub(super) failure: Option<String>,
}

pub(crate) type State = Rc<RefCell<Shared>>;

pub(crate) fn set_text(value: impl Into<String>) -> SharedString {
    SharedString::from(value.into())
}

/// The launcher's paths for the game selected in the rail: its own Documents data folder
/// (`Options.ini`, Replays, `GeneralsOnlineData`). The Zero Hour machinery (community patch, map
/// cache, `settings.json`) keeps using `Shared::paths`, which is Zero Hour's.
pub(super) fn game_paths(shared: &Shared) -> AppPaths {
    shared.paths.for_game(shared.session.game)
}
