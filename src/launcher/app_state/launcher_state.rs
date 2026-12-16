use super::{
    client_folder::{installed_client, repair_view},
    finish::save_client_crash_reports,
};
use crate::{
    anticheat::restart,
    game::{
        datapacks,
        detect::Game,
        launch::{self, LaunchError, LaunchOptions, LaunchPlan},
        layout, patch_pack,
        paths::AppPaths,
        profiles, version,
    },
    platform::{
        anticheat_runtime::AntiCheatRuntime,
        display, exemeta, fsutil, log,
        profile::{self, Profile},
    },
    settings::{
        client::{self, read_client_anticheat},
        config::UpdaterSettings,
        ini::IniDocument,
        json::{Channel, LauncherSettingsFile, SettingsError},
    },
};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

/// launcher.json plus the effective launch options for the launcher home.
#[derive(Debug)]
pub struct LauncherState {
    pub game: Game,
    /// The Zero Hour retail folder.
    pub game_dir: PathBuf,
    /// The Generals retail folder (empty when Generals is not set up).
    pub generals_dir: PathBuf,
    pub launcher: LauncherSettingsFile,
    pub options: LaunchOptions,
    /// The channels serve new clients when a content key is configured, else only new clients found in game folders.
    pub delivery: bool,
    /// The games whose live channel follows the new feed because a live pointer is published.
    pub new_on_live: Vec<Game>,
    /// The games whose test channel has no published pointer, which the Test channel then does not offer.
    pub test_off: Vec<Game>,
}

fn resolve_options(
    launcher: &LauncherSettingsFile,
    paths: &AppPaths,
    args: &[OsString],
) -> LaunchOptions {
    let ini = match IniDocument::read(&paths.options_ini()) {
        Ok(document) => document.values(),
        Err(error) => {
            log::warning("Settings", &format!("Options.ini is unreadable: {error}"));
            Default::default()
        }
    };
    let windowed = launcher.windowed || args.iter().any(|arg| arg.eq_ignore_ascii_case("-win"));
    let fit = |wanted| fit_resolution(wanted, windowed);
    LaunchOptions::resolve(launcher, &ini, fit, args)
}

/// The saved resolution made one the primary display offers, or the default size when none is saved.
fn fit_resolution(wanted: Option<(i32, i32)>, windowed: bool) -> (i32, i32) {
    let (supported, native) = display_facts();
    match wanted {
        Some(_) => display::usable_resolution(wanted, &supported, native),
        None => profile::Active::DEFAULT_WINDOW.default_resolution(windowed, native),
    }
}

/// The supported list and the native resolution of the primary display.
#[cfg(not(test))]
fn display_facts() -> (Vec<(i32, i32)>, (i32, i32)) {
    use display::Display;
    let screen = profile::Active::display();
    (screen.supported_resolutions(), screen.native_resolution())
}

/// Unit tests never depend on the display of the machine that runs them.
#[cfg(test)]
fn display_facts() -> (Vec<(i32, i32)>, (i32, i32)) {
    (Vec::new(), display::FALLBACK)
}

impl LauncherState {
    /// The first load of the home, which falls back to defaults on problems and never overwrites a malformed launcher.json.
    pub fn load(paths: &AppPaths, game_dir: PathBuf, args: &[OsString]) -> Self {
        let launcher = match LauncherSettingsFile::load_or_create(&paths.launcher_json()) {
            Ok(settings) => settings,
            Err(error) => {
                log::error(
                    "Settings",
                    "Failed to load launcher.json; using defaults",
                    &error,
                );
                LauncherSettingsFile::default()
            }
        };
        let options = resolve_options(&launcher, paths, args);
        Self {
            game: Game::ZeroHour,
            game_dir,
            generals_dir: PathBuf::new(),
            launcher,
            options,
            delivery: false,
            new_on_live: Vec::new(),
            test_off: Vec::new(),
        }
    }

    /// Resolves the options again from the rail game's Options.ini, because a stale resolution would override the command line.
    pub fn reread_options(&mut self, paths: &AppPaths, args: &[OsString]) {
        self.options = resolve_options(&self.launcher, &paths.for_game(self.game), args);
    }

    /// Whether the game of the rail can be played: its new client is installed and its channel offers it.
    pub fn client_installed(&self, paths: &AppPaths) -> bool {
        if self.test_closed() {
            return false;
        }
        if self.follows_new_client() {
            return installed_client(paths, self.game, self.retail_dir(), self.delivery_channel())
                .is_some();
        }
        self.new_client_folder(paths).is_some()
    }

    /// No feed offers a client of the game of the rail on this channel and none is installed.
    pub fn nothing_offered(&self, paths: &AppPaths) -> bool {
        !self.client_installed(paths) && !self.follows_new_client()
    }

    /// The Live channel has a client of the game of the rail: a published live pointer.
    pub fn live_offered(&self) -> bool {
        self.new_on_live.contains(&self.game)
    }

    /// The Test channel offers new clients, which the Live channel may not.
    pub fn test_channel_offered(&self) -> bool {
        self.delivery && !self.test_off.contains(&self.game)
    }

    /// The Test channel is picked but has no pointer for the game of the rail, so nothing plays.
    fn test_closed(&self) -> bool {
        self.delivery && self.use_test_client() && !self.test_channel_offered()
    }

    /// The game of the rail runs the new client on the test channel, or on live once its pointer is published, and never without delivery.
    pub fn follows_new_client(&self) -> bool {
        if self.use_test_client() {
            return self.test_channel_offered();
        }
        self.delivery && self.new_on_live.contains(&self.game)
    }

    pub fn delivery_channel(&self) -> Channel {
        if self.use_test_client() {
            Channel::Test
        } else {
            Channel::Live
        }
    }

    /// The game folder of the new client that Play runs, which with delivery applies only while the channel follows the new feed.
    pub fn new_client_folder(&self, paths: &AppPaths) -> Option<PathBuf> {
        if !self.new_client_allowed() {
            return None;
        }
        installed_client(paths, self.game, self.retail_dir(), self.delivery_channel())
    }

    /// The folder whose `versions` holds the data packs of the new client, among them the community patch.
    pub fn patch_pack_folder(&self, paths: &AppPaths) -> Option<PathBuf> {
        let folder = self.new_client_folder(paths)?;
        Some(folder.parent().unwrap_or(&folder).to_path_buf())
    }

    /// The community patch release the channel's pack feed installed last.
    pub fn community_patch_recorded(&self, paths: &AppPaths) -> Option<String> {
        let cache = paths.community_patch_cache();
        patch_pack::picked_release(&cache, self.delivery_channel())
            .or_else(|| patch_pack::channel_release(&cache, self.delivery_channel()))
    }

    /// The executable of the client Play runs, which without a client is the new client's name in the retail folder, so a check reports it missing.
    pub fn play_client_exe(&self, paths: &AppPaths) -> PathBuf {
        match self.new_client_folder(paths) {
            Some(folder) => folder.join(self.game.client_exe()),
            None => self.retail_dir().join(self.game.client_exe()),
        }
    }

    /// The release of the new client Play runs, from its install record.
    pub fn play_client_release(&self, paths: &AppPaths) -> Option<String> {
        self.new_client_folder(paths)?;
        crate::game::versions::State::read(&crate::game::layout::install_state_file(
            paths, self.game,
        ))
        .get(self.delivery_channel())
        .map(|marker| marker.release.clone())
    }

    pub fn runs_new_client(&self, paths: &AppPaths) -> bool {
        self.new_client_folder(paths).is_some()
    }

    /// The new client may run for the game of the rail: always without delivery, with it only
    /// while the channel follows the new feed.
    pub fn new_client_allowed(&self) -> bool {
        !self.delivery || self.follows_new_client()
    }

    /// The Community Patch file in Documents asks for a repair only when the switch is on and no
    /// new client plays, because the new client loads the patch from its own data packs.
    pub fn documents_patch_checked(&self, switch: bool) -> bool {
        switch && !self.new_client_allowed()
    }

    /// The folder of the client Play runs, so each client's Easy Anti-Cheat is looked at and repaired in its own folder.
    pub fn anticheat_folder(&self, paths: &AppPaths) -> PathBuf {
        self.new_client_folder(paths)
            .unwrap_or_else(|| self.retail_dir().to_path_buf())
    }

    /// The home offers to install the new client of the game of the rail: the channel follows the
    /// new feed, no client yet and a retail folder for its `-setCwd`.
    pub fn can_install_client(&self, paths: &AppPaths) -> bool {
        self.follows_new_client()
            && !self.retail_dir().as_os_str().is_empty()
            && installed_client(paths, self.game, self.retail_dir(), self.delivery_channel())
                .is_none()
    }

    /// The channel offers the Generals client but no Generals folder is known, so the home asks
    /// for the folder instead of an install.
    pub fn needs_generals_folder(&self) -> bool {
        self.game == Game::Generals
            && self.follows_new_client()
            && self.retail_dir().as_os_str().is_empty()
    }

    /// The home may offer to update the installed new client: the channel follows the new feed
    /// and there is a client in the game folder.
    pub fn can_update_client(&self, paths: &AppPaths) -> bool {
        self.follows_new_client()
            && installed_client(paths, self.game, self.retail_dir(), self.delivery_channel())
                .is_some()
    }

    /// The channel selector is offered when delivery serves a test channel.
    pub fn offers_channel(&self) -> bool {
        self.delivery
    }

    pub fn retail_dir(&self) -> &Path {
        self.retail_dir_of(self.game)
    }

    pub fn retail_dir_of(&self, game: Game) -> &Path {
        match game {
            Game::ZeroHour => &self.game_dir,
            Game::Generals => &self.generals_dir,
        }
    }

    /// The client a repair checks and fixes: the one of the rail game and channel, `None` when
    /// that channel plays no new client or the game has no folder.
    pub fn repair_target(&self) -> Option<(Game, Channel)> {
        (self.follows_new_client() && !self.retail_dir().as_os_str().is_empty())
            .then(|| (self.game, self.delivery_channel()))
    }

    /// `channel` selects the test environment.
    pub fn use_test_client(&self) -> bool {
        self.launcher.channel() == Channel::Test
    }

    /// Persists the channel choice after rereading the file, so edits made elsewhere survive.
    pub fn set_use_test_client(
        &mut self,
        paths: &AppPaths,
        use_test: bool,
    ) -> Result<(), SettingsError> {
        let path = paths.launcher_json();
        let mut latest = LauncherSettingsFile::load_or_create(&path)?;
        latest.set_channel(if use_test {
            Channel::Test
        } else {
            Channel::Live
        });
        latest.save(&path)?;
        self.launcher = latest;
        Ok(())
    }

    /// Persists the auto-update setting after rereading the file, so edits made elsewhere survive.
    pub fn set_auto_update(&mut self, paths: &AppPaths, on: bool) -> Result<(), SettingsError> {
        let path = paths.launcher_json();
        let mut latest = LauncherSettingsFile::load_or_create(&path)?;
        latest.set_auto_update(on);
        latest.save(&path)?;
        self.launcher = latest;
        Ok(())
    }

    /// Zero Hour loads the community patch unless the active profile leaves it out. Generals has
    /// no patch.
    pub fn community_patch_wanted(&self) -> bool {
        self.game == crate::game::detect::Game::ZeroHour
            && self.profiles().active_profile().wants_community_patch()
    }

    /// The patch request of a Play that needs the patch, `None` when the patch is turned off, the game has none or no new client is installed.
    pub fn patch_request(
        &self,
        paths: &AppPaths,
        updater: &UpdaterSettings,
    ) -> Option<patch_pack::Request> {
        self.community_patch_wanted()
            .then(|| self.community_patch_request(paths, updater))
            .flatten()
    }

    /// The community patch install request, owned so it can move to a background thread.
    pub fn community_patch_request(
        &self,
        paths: &AppPaths,
        updater: &UpdaterSettings,
    ) -> Option<patch_pack::Request> {
        let game_folder = self.patch_pack_folder(paths)?;
        self.community_patch_request_at(paths, updater, game_folder)
    }

    /// [`Self::community_patch_request`] for the game folder `game_folder`, which an install
    /// names before its client is in place.
    /// The community patch an install or Repair of `game` and `channel` brings along: only for the
    /// rail's game and channel and only while the active playset loads it, so a patch the player
    /// turned off stays off.
    pub fn install_patch_request(
        &self,
        paths: &AppPaths,
        updater: &UpdaterSettings,
        game: Game,
        channel: Channel,
        game_folder: PathBuf,
    ) -> Option<patch_pack::Request> {
        (self.community_patch_wanted() && (self.game, self.delivery_channel()) == (game, channel))
            .then(|| self.community_patch_request_at(paths, updater, game_folder))
            .flatten()
    }

    pub fn community_patch_request_at(
        &self,
        paths: &AppPaths,
        updater: &UpdaterSettings,
        game_folder: PathBuf,
    ) -> Option<patch_pack::Request> {
        let documents_file =
            fsutil::resolve_below(paths.documents_data(), &updater.community_patch.file).ok()?;
        Some(patch_pack::Request {
            game: self.game,
            enabled: self.community_patch_wanted(),
            game_folder,
            documents_file,
            known: version::known_patch_hashes(updater, &paths.community_patch_cache()),
            channel_release: self.community_patch_recorded(paths),
        })
    }

    /// Before Play, writes the environment, crash report and data pack keys into settings.client.json, logging problems and returning what the active profile made of `custom\`.
    pub fn write_client_settings(&self, paths: &AppPaths) -> Option<profiles::Resolved> {
        let folder = self.new_client_folder(paths)?;
        let settings = paths.client_json();
        let environment = if self.use_test_client() {
            client::Environment::Test
        } else {
            client::Environment::Live
        };
        if let Err(error) = client::save_environment(&settings, environment, false) {
            log::warning(
                "Settings",
                &format!("Could not write network.environment: {error}"),
            );
        }
        save_client_crash_reports(paths, self.launcher.send_crash_reports());
        let info = exemeta::read(&folder.join(self.game.client_exe())).ok()?;
        let baseline = info.baseline_data_pack.as_deref().map(baseline_version)?;
        self.apply_profile(paths, &folder, baseline)
    }

    /// The profiles of the game of the rail, with the built-in one first.
    pub fn profiles(&self) -> profiles::GameProfiles {
        profiles::read(&self.launcher, self.game)
    }

    /// Makes `id` the active profile of the game of the rail, after rereading the file so edits made elsewhere survive.
    pub fn set_active_profile(&mut self, paths: &AppPaths, id: &str) -> Result<(), SettingsError> {
        self.update_profiles(paths, |all| all.set_active(id))
    }

    /// Changes the profiles of the game of the rail and saves them, after rereading the file so
    /// edits made elsewhere survive. A refused change saves nothing.
    pub fn update_profiles(
        &mut self,
        paths: &AppPaths,
        change: impl FnOnce(&mut profiles::GameProfiles) -> Result<(), profiles::ProfileError>,
    ) -> Result<(), SettingsError> {
        let path = paths.launcher_json();
        let mut latest = LauncherSettingsFile::load_or_create(&path)?;
        let mut all = profiles::read(&latest, self.game);
        change(&mut all).map_err(|error| SettingsError::Io(io::Error::other(error.to_string())))?;
        profiles::write(&mut latest, self.game, &all);
        latest.save(&path)?;
        self.launcher = latest;
        Ok(())
    }

    /// Whether Play loads at least one of the player's own mods: the active profile has an entry
    /// of `custom\` that is there, in the game folder of the client Play runs.
    pub fn loads_custom_mods(&self, paths: &AppPaths) -> bool {
        self.patch_pack_folder(paths).is_some_and(|game_folder| {
            profiles::loads_custom(&game_folder, &self.profiles().active_profile())
        })
    }

    /// Writes `data.include` for the active profile: its `custom\` entries first, then its
    /// installed catalog add-ons and patches, then its catalog mods, then its downloaded Workbench
    /// add-ons in its order, then the default data packs. `custom\` and `mods\` are left untouched.
    pub fn apply_profile(
        &self,
        paths: &AppPaths,
        folder: &Path,
        baseline: &str,
    ) -> Option<profiles::Resolved> {
        // The client folder is the live or test folder of the game folder.
        let game_folder = folder.parent().unwrap_or(folder);
        let settings = paths.client_json();
        let all = self.profiles();
        let profile = all.active_profile();
        let resolved = profiles::resolve(game_folder, &profile);
        let choices = crate::game::store::Choices::read(&paths.store_choices());
        let addons = profile
            .addons
            .iter()
            .filter_map(|name| {
                let version = datapacks::newest(game_folder, name)?;
                Some(datapacks::PackName {
                    name: name.clone(),
                    version,
                })
            })
            .collect();
        // Every add-on the launcher placed, in any profile, is the launcher's to list or drop.
        let mut owned = choices.addons(self.game);
        owned.extend(all.addons_in_use());
        let selection = datapacks::Selection {
            user: Vec::new(),
            baseline_version: baseline.to_owned(),
            community_patch: self
                .community_patch_wanted()
                .then(|| {
                    datapacks::community_patch_release(
                        game_folder,
                        self.community_patch_recorded(paths),
                    )
                })
                .flatten(),
            addons,
        };
        let mut include = resolved.include.clone();
        include.extend(datapacks::include_list(
            self.game,
            folder,
            game_folder,
            &selection,
        ));
        let baseline_file =
            layout::data_dir(folder).join(datapacks::baseline(self.game, baseline).file_name());
        if !baseline_file.is_file() {
            return None;
        }
        if let Err(error) = datapacks::apply_include(
            &settings,
            folder,
            game_folder,
            &include,
            &profile.exclude,
            &owned,
            &patch_pack::kept_releases(&paths.community_patch_cache()),
            false,
        ) {
            log::warning(
                "Settings",
                &format!("Could not write data.include: {error}"),
            );
            return None;
        }
        Some(resolved)
    }

    /// Resolves the launch of the game folder client without starting it, where the anti-cheat toggle comes from settings.client.json.
    pub fn plan_route(
        &self,
        paths: &AppPaths,
        game_args: &[OsString],
        offline: bool,
        eac_installed: bool,
    ) -> Result<LaunchPlan, LaunchError> {
        if self.new_client_folder(paths).is_none() {
            return Err(LaunchError::ExecutableMissing(self.game.client_exe()));
        }
        self.plan_play_game(paths, game_args, offline, eac_installed)
    }

    fn plan_play_game(
        &self,
        paths: &AppPaths,
        game_args: &[OsString],
        offline: bool,
        eac_installed: bool,
    ) -> Result<LaunchPlan, LaunchError> {
        let game = self.game;
        let channel = self.delivery_channel();
        // An update that was interrupted is finished from the kept versions before Play starts.
        repair_view(paths, game, self.retail_dir(), channel)
            .map_err(|error| LaunchError::Spawn(io::Error::other(error.to_string())))?;
        let folder = installed_client(paths, game, self.retail_dir(), channel)
            .ok_or_else(|| LaunchError::ExecutableMissing(game.client_exe()))?;
        let anticheat = read_client_anticheat(&paths.client_json());
        let pending = restart::pending_now(&paths.pending_restart()).map(|p| p.component);
        launch::plan_game_launch(&launch::GameLaunchInputs {
            game,
            game_folder: &folder,
            retail_dir: self.retail_dir(),
            anticheat: &anticheat,
            protected_start: profile::Active::anticheat_runtime().protected_start(game),
            eac_installed,
            service_folder: paths.local_root(),
            overlays: &[],
            incoming_args: game_args,
            options: self.options,
            offline,
            pending_restart: pending,
        })
    }
}

/// The version in the exe's `GenOnlineBaselineDataPack`: the value may also carry a `name@`
/// prefix and the `.gpk` suffix.
fn baseline_version(value: &str) -> &str {
    let version = value.rsplit('@').next().unwrap_or(value);
    version.strip_suffix(".gpk").unwrap_or(version)
}

#[cfg(test)]
mod tests;
