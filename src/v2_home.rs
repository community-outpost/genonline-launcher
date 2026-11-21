//! The home's PATCH_FORMAT v2 wiring (6.1, 6.6, 6.7, 13.1, 13.2; phase B3 T6, spec S8).
//!
//! Which path the home's game takes ([`decide`]), the v2 check's [`Outcome`] as a home event
//! ([`check_event`]), the v2 update with the first-run migration ([`update`], [`after_install`]),
//! the "launched once" fact and the once-only legacy cleanup ([`after_launch`],
//! [`cleanup_if_due`], [`quarantine_elevated`]) and the start-up recovery
//! ([`recover_at_startup`]). Everything here is a function of files and its inputs; `main.rs`
//! only runs these off the UI thread and dispatches what they return. When `content_format` is
//! `legacy` for the active profile's channel (`live` in the shipped configuration) nothing here
//! is used: [`decide`] says [`HomePath::Legacy`] and the home keeps its legacy check, update and
//! Play.
//!
//! The home's game is Zero Hour ([`HOME_GAME`]): the home has no game picker and plays the Zero
//! Hour folder of setup.
//!
//! Durable facts (`%LOCALAPPDATA%\GeneralsOnline\v2-home.json`, beside `cleanup.json`): the games
//! whose first-run settings import ran, and the games whose v2 client started once. The cleanup
//! itself records what it moved in `cleanup.json` (`updater::v2::cleanup`).

use crate::{
    config::UpdaterSettings,
    detect::Game,
    fsutil,
    i18n::Language,
    log,
    main_page::{Event, Offer},
    paths::AppPaths,
    process::{self, LaunchError, ProcessTable},
    profiles::{self, Builtin, InstalledPack, Tier},
    settings::{
        import::{self, ImportReport},
        json::LauncherSettingsFile,
    },
    text,
    updater::{
        Cancel, UpdateError,
        diskspace::FreeSpace,
        helper::{self, Elevator, Job},
        prepare,
        v2::{
            self, ClientFolders, ClientProcesses, DescribeOutcome, Gate, InstallError, Installed,
            ObjectStore, Outcome, PackFolders, PackSettings, Recovery, SequenceStore, Target,
            TargetInstalled, TrustedKeys, V2Client, V2Game,
            cleanup::{self, CleanupInput, CleanupOutcome, CleanupRecord, QuarantineRequest},
        },
    },
};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

/// Log area.
pub const AREA: &str = "Content (v2)";
/// The home's game.
pub const HOME_GAME: Game = Game::ZeroHour;
/// The channels whose client folders the start-up recovery looks at (S1 machine names).
pub const CHANNELS: [&str; 3] = ["live", "test", "dev"];
/// The official pack the imported profile turns off (13.1 step 4, 9.2).
pub const COMMUNITY_PATCH: &str = "community_patch";
/// The official Generals Online pack.
pub const GENERALS_ONLINE: &str = "generals_online";
/// The name of the profile the settings import makes when the community patch was off.
pub const IMPORTED_PROFILE_NAME: &str = "Imported settings";
const STATE_LIMIT: u64 = 64 * 1024;

/// The `detect::Game` of a v2 game.
pub fn detect_game(game: V2Game) -> Game {
    match game {
        V2Game::ZeroHour => Game::ZeroHour,
        V2Game::Generals => Game::Generals,
    }
}

// ---- the path a game takes ------------------------------------------------------------------

/// The active profile of a game: its id, its client channel and its file (the `-packs` file).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveProfile {
    pub id: String,
    pub channel: String,
    pub file: PathBuf,
}

/// `launcher.json` as it is on disk now (missing or unreadable: the defaults). Read-only.
pub fn read_launcher_json(paths: &AppPaths) -> LauncherSettingsFile {
    fs::read_to_string(paths.launcher_json())
        .ok()
        .and_then(|text| LauncherSettingsFile::parse(&text).ok())
        .unwrap_or_default()
}

/// The active profile of `game` (9.2): `launcher.json` `active_profile`, else the official
/// built-in. A chosen profile that is missing, unreadable or for another game falls back to the
/// official one; a profile without a usable channel (or no profile file yet) uses `live`.
pub fn active_profile(
    paths: &AppPaths,
    launcher: &LauncherSettingsFile,
    game: Game,
) -> ActiveProfile {
    let dir = paths.profiles();
    let official = Builtin::Official.id(game);
    let usable = |id: &str| {
        profiles::load(&dir, id)
            .ok()
            .flatten()
            .filter(|profile| profile.game == game)
    };
    let chosen = profiles::active_profile_id(launcher, game);
    let (id, profile) = match usable(&chosen) {
        Some(profile) => (chosen, Some(profile)),
        None => {
            if chosen != official {
                log::warning(
                    AREA,
                    &format!("The active profile {chosen} cannot be used; using {official}"),
                );
            }
            let profile = usable(&official);
            (official, profile)
        }
    };
    let channel = profile
        .map(|profile| profile.channel)
        .filter(|channel| v2::safe_segment(channel))
        .unwrap_or_else(|| profiles::OFFICIAL_CHANNEL.to_owned());
    let file = profiles::profile_path(&dir, &id).unwrap_or_else(|_| dir.join(format!("{id}.json")));
    ActiveProfile { id, channel, file }
}

/// Which path the home's game takes (13.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomePath {
    /// The legacy check, update and Play, unchanged.
    Legacy,
    /// v2 check, update and Play with the profile's client.
    V2(ActiveProfile),
    /// v2 is enabled but no v2 client is installed yet: the v2 check runs and offers the first
    /// v2 install (13.1); Play stays legacy until that install finished.
    FirstInstall(ActiveProfile),
    /// The installed v2 client needs a newer launcher (its `requires_launcher`).
    LauncherTooOld(String),
}

impl HomePath {
    /// The check and the update go through v2.
    pub fn runs_v2_check(&self) -> bool {
        matches!(self, Self::V2(_) | Self::FirstInstall(_))
    }

    /// The profile Play starts the v2 client with; `None` for a legacy Play.
    pub fn v2_play(&self) -> Option<&ActiveProfile> {
        match self {
            Self::V2(profile) => Some(profile),
            _ => None,
        }
    }
}

/// The path for one game: `enabled` is `updater::v2::enabled` for the profile's channel,
/// `describe` the installed client's `-describe`, `gate` the 13.2 gate over it
/// (`updater::v2::use_v2`) and `profile` the active profile. Not enabled is legacy; then the gate decides, except that no installed client
/// means the first v2 install.
pub fn decide(
    enabled: bool,
    describe: &DescribeOutcome,
    gate: &Gate,
    profile: ActiveProfile,
) -> HomePath {
    if !enabled {
        return HomePath::Legacy;
    }
    match gate {
        Gate::V2(_) => HomePath::V2(profile),
        Gate::LauncherTooOld(required) => HomePath::LauncherTooOld(required.clone()),
        Gate::Legacy if *describe == DescribeOutcome::NoClient => HomePath::FirstInstall(profile),
        Gate::Legacy => HomePath::Legacy,
    }
}

/// The home's path now (off the UI thread: `-describe` may take up to 10 s): the active profile
/// from `launcher.json` as it is on disk, v2 enabled for its channel, the installed client's
/// `-describe` and the 13.2 gate, through [`decide`].
pub fn route(paths: &AppPaths, settings: &UpdaterSettings) -> HomePath {
    let profile = active_profile(paths, &read_launcher_json(paths), HOME_GAME);
    let enabled = v2::enabled(settings, &profile.channel);
    if !enabled {
        return HomePath::Legacy;
    }
    let describe = v2::describe(paths, &profile.channel, V2Game::from(HOME_GAME));
    let gate = v2::use_v2(
        settings,
        &profile.channel,
        describe.clone(),
        crate::selfupdate::running_version(),
    );
    let path = decide(enabled, &describe, &gate, profile);
    log::info(
        AREA,
        &format!("Client {describe:?}, gate {gate:?}: the home uses {path:?}"),
    );
    path
}

// ---- the check -------------------------------------------------------------------------------

/// The v2 check of the home's game on `channel` (6.1), limited to `budget` as a whole (the
/// legacy check's budget): a timeout is unreachable.
pub async fn check(
    settings: &UpdaterSettings,
    paths: &AppPaths,
    channel: &str,
    budget: std::time::Duration,
) -> Outcome {
    let client = match V2Client::from_settings(settings) {
        Ok(client) => client,
        Err(error) => return Outcome::Unreachable(error),
    };
    let keys = TrustedKeys::compiled_in().unwrap_or_default();
    let store = SequenceStore::new(paths);
    let checked = client.check(
        channel,
        V2Game::from(HOME_GAME),
        &keys,
        &store,
        chrono::Utc::now(),
        crate::selfupdate::running_version(),
    );
    match tokio::time::timeout(budget, checked).await {
        Ok(outcome) => outcome,
        Err(_) => Outcome::Unreachable("the content check timed out".into()),
    }
}

/// The offer of a valid target: the client release id and the size of every file it lists.
pub fn offer(target: &Target) -> Offer {
    let packs = target
        .packs
        .iter()
        .flat_map(|pack| pack.files.iter())
        .map(|file| file.size);
    let size = target
        .client
        .files
        .iter()
        .map(|file| file.size)
        .chain(packs)
        .sum();
    Offer {
        version: target.client.id.clone(),
        size,
        repair: false,
    }
}

/// An update is needed (6.1 step 6): the installed client release
/// (`ClientFolders::installed`) or any official pack's `current.json` differs from the target.
pub fn update_needed(paths: &AppPaths, target: &Target) -> bool {
    let game = target.pointer.game;
    let Ok(folders) = ClientFolders::new(paths, &target.pointer.channel, game) else {
        return true;
    };
    let wanted = Installed {
        id: target.client.id.clone(),
        manifest_sha256: target.pointer.client.sha256.to_ascii_lowercase(),
    };
    if folders.installed().as_ref() != Some(&wanted) {
        return true;
    }
    target.packs.iter().any(|release| {
        let current = PackFolders::new(paths, game, &release.name)
            .ok()
            .and_then(|packs| packs.current());
        current.is_none_or(|record| {
            record.id != release.id || !record.sha256.eq_ignore_ascii_case(&release.manifest_sha256)
        })
    })
}

/// The home event of a v2 check (6.6, 6.7): valid offers an update when `update_needed` says so
/// (else up to date), unreachable and stale are the offline "update service unavailable", invalid
/// blocks Play with Retry, and a too-old launcher is `Event::LauncherTooOld`. `None` for
/// `NotConfigured` (no trusted keys): the caller keeps the legacy path.
pub fn check_event(
    outcome: &Outcome,
    update_needed: impl FnOnce(&Target) -> bool,
    language: Language,
) -> Option<Event> {
    Some(match outcome {
        Outcome::NotConfigured => return None,
        Outcome::Valid(target) => {
            Event::UpdateChecked(update_needed(target).then(|| offer(target)))
        }
        Outcome::Unreachable(detail) | Outcome::Stale(detail) => {
            log::warning(AREA, &format!("The content check is offline: {detail}"));
            Event::UpdateCheckFailed
        }
        Outcome::Invalid(detail) => {
            log::warning(AREA, &format!("The content check is invalid: {detail}"));
            Event::UpdateCheckInvalid {
                message: text::update_unverified_text(language),
            }
        }
        Outcome::LauncherTooOld(detail) => {
            log::warning(AREA, &format!("This launcher is too old: {detail}"));
            Event::LauncherTooOld
        }
    })
}

// ---- the update ------------------------------------------------------------------------------

/// What [`update`] needs.
pub struct UpdateInputs<'a> {
    pub paths: &'a AppPaths,
    pub client: &'a V2Client,
    pub target: &'a Target,
    /// The retail game folder (adopt looks there).
    pub retail: &'a Path,
    /// The game's vertical resolution, for pack variants.
    pub height: u32,
    pub processes: &'a (dyn ClientProcesses + Sync),
    pub free_space: &'a dyn FreeSpace,
    pub cancel: &'a Cancel,
}

/// No record `client\<channel>\<game>.json` yet: the first v2 install of that channel and game.
pub fn first_install(paths: &AppPaths, target: &Target) -> bool {
    ClientFolders::new(paths, &target.pointer.channel, target.pointer.game)
        .map(|folders| !folders.record().exists())
        .unwrap_or(true)
}

/// The v2 update (6.2 to 6.4, 13.1 steps 2 to 4): on the first install the retail folder's
/// matching files are adopted into the store first (a failure there only costs a download), then
/// the whole target is installed (`install_target`), then [`after_install`] writes the built-in
/// profiles, rewrites the changed pack folders and runs the settings import once. No step needs
/// elevation: everything is under `%LOCALAPPDATA%`.
pub async fn update(inputs: &UpdateInputs<'_>) -> Result<TargetInstalled, InstallError> {
    let (paths, target) = (inputs.paths, inputs.target);
    if first_install(paths, target) {
        let store = ObjectStore::new(paths);
        match v2::adopt::adopt(target, inputs.retail, &store, inputs.cancel) {
            Ok(report) => log::info(
                AREA,
                &format!(
                    "Adopted {} file(s) ({} bytes) from the game folder; {} already stored, {} absent, {} skipped",
                    report.adopted,
                    report.bytes,
                    report.already,
                    report.absent,
                    report.skipped.len()
                ),
            ),
            Err(InstallError::Cancelled) => return Err(InstallError::Cancelled),
            Err(error) => log::warning(
                AREA,
                &format!("Adopting the game folder's files failed ({error}); downloading them"),
            ),
        }
    }
    let settings = PackSettings {
        height: inputs.height,
        choices: Default::default(),
    };
    let installed = v2::install_target(
        inputs.client,
        target,
        paths,
        &settings,
        inputs.processes,
        inputs.free_space,
        inputs.cancel,
    )
    .await?;
    log::info(
        AREA,
        &format!(
            "Installed client {} and {} pack(s) for {} {}",
            installed.client.id,
            installed.packs.len(),
            target.pointer.channel,
            target.pointer.game.machine_name()
        ),
    );
    after_install(paths, target, &installed);
    Ok(installed)
}

/// What [`after_install`] did.
#[derive(Debug, Default)]
pub struct AfterInstall {
    /// Both built-in profiles were written.
    pub builtins: bool,
    /// Profiles whose pack folders were rewritten (6.4 step 4).
    pub rewritten: Vec<String>,
    /// The first-run settings import, when it ran now.
    pub first_run: Option<FirstRun>,
}

/// The first-run settings import (13.1 step 4).
#[derive(Debug)]
pub struct FirstRun {
    pub import: Result<ImportReport, String>,
    /// The imported profile made active, if one was made.
    pub imported_profile: Option<String>,
}

/// The tier of an official pack (3.3): the community patch below Generals Online.
fn tier_of(name: &str) -> Tier {
    if name == COMMUNITY_PATCH {
        Tier::CommunityPatch
    } else {
        Tier::GeneralsOnline
    }
}

/// After a successful install: writes both built-in profiles from the installed packs, points
/// every profile at each pack's new folder (6.4 step 4), then runs the first-run settings import
/// once per game ([`FirstRun`]). Failures are logged; the install stands.
pub fn after_install(
    paths: &AppPaths,
    target: &Target,
    installed: &TargetInstalled,
) -> AfterInstall {
    let (v2_game, dir) = (target.pointer.game, paths.profiles());
    let game = detect_game(v2_game);
    let mut done = AfterInstall::default();
    // The installed packs in the target's (stack) order, with their current release folders.
    let packs: Vec<(InstalledPack, bool)> = installed
        .packs
        .iter()
        .filter_map(|pack| {
            let folders = PackFolders::new(paths, v2_game, &pack.name).ok()?;
            let changed = pack.previous.as_ref() != Some(&pack.record);
            let installed = InstalledPack {
                name: pack.name.clone(),
                folder: folders.folder(&pack.record.folder),
                tier: tier_of(&pack.name),
            };
            Some((installed, changed))
        })
        .collect();
    let builtin: Vec<InstalledPack> = packs.iter().map(|(pack, _)| pack.clone()).collect();
    match profiles::write_builtins(&dir, game, &builtin) {
        Ok(()) => done.builtins = true,
        Err(error) => log::warning(
            AREA,
            &format!("Could not write the built-in profiles: {error}"),
        ),
    }
    for (pack, _) in packs.iter().filter(|(_, changed)| *changed) {
        match profiles::rewrite_pack_folder(&dir, &pack.name, &pack.folder) {
            Ok(ids) => done.rewritten.extend(ids),
            Err(error) => log::warning(
                AREA,
                &format!(
                    "Could not point the profiles at the new {} folder: {error}",
                    pack.name
                ),
            ),
        }
    }
    done.first_run = first_run_import(paths, target, game);
    done
}

/// The settings import of 13.1 step 4, once per game (`v2-home.json`): `settings.json` into
/// `client.json` (`settings::import::import_settings`); when the community patch was off there,
/// the imported profile ([`imported_profile`]) is made active, otherwise the official one.
fn first_run_import(paths: &AppPaths, target: &Target, game: Game) -> Option<FirstRun> {
    let name = target.pointer.game.machine_name();
    if HomeState::load(paths).settings_imported.contains(name) {
        return None;
    }
    let import = import::import_settings(&paths.settings_json(), &paths.client_json())
        .map_err(|error| error.to_string());
    match &import {
        Ok(report) => log::info(
            AREA,
            &format!(
                "Settings import: {:?}, {} key(s) imported, {} kept",
                report.outcome,
                report.imported.len(),
                report.skipped.len()
            ),
        ),
        Err(error) => log::warning(AREA, &format!("The settings import failed: {error}")),
    }
    let patch_off = import
        .as_ref()
        .is_ok_and(|report| report.community_patch_off);
    let imported_profile = if patch_off {
        imported_profile(paths, target, game)
    } else {
        None
    };
    let active =
        LauncherSettingsFile::load_or_create(&paths.launcher_json()).and_then(|mut file| {
            file.set_active_profile(profiles::game_tag(game), imported_profile.as_deref());
            file.save(&paths.launcher_json())
        });
    if let Err(error) = active {
        log::warning(AREA, &format!("Could not set the active profile: {error}"));
    }
    if let Err(error) = HomeState::update(paths, |state| {
        state.settings_imported.insert(name.to_owned());
    }) {
        log::warning(
            AREA,
            &format!("Could not record the settings import: {error}"),
        );
    }
    Some(FirstRun {
        import,
        imported_profile,
    })
}

/// "Imported settings": the official profile with the community patch off (9.2), unless the
/// game has no community patch pack or the pointer marks it mandatory (then one line is logged).
fn imported_profile(paths: &AppPaths, target: &Target, game: Game) -> Option<String> {
    match target
        .packs
        .iter()
        .find(|pack| pack.name == COMMUNITY_PATCH)
    {
        None => {
            log::info(
                AREA,
                "The community patch was off in settings.json, but this game has no community patch pack; no imported profile",
            );
            None
        }
        Some(pack) if pack.mandatory => {
            log::info(
                AREA,
                "The community patch was off in settings.json, but it is mandatory; no imported profile",
            );
            None
        }
        Some(_) => match profiles::duplicate(
            &paths.profiles(),
            &Builtin::Official.id(game),
            IMPORTED_PROFILE_NAME,
            &[(COMMUNITY_PATCH, false)],
        ) {
            Ok((id, _)) => Some(id),
            Err(error) => {
                log::warning(
                    AREA,
                    &format!("Could not make the imported profile: {error}"),
                );
                None
            }
        },
    }
}

// ---- durable facts ---------------------------------------------------------------------------

/// `v2-home.json`. Unknown keys are kept.
#[derive(Debug, Default, Serialize, Deserialize)]
struct HomeState {
    /// Games (machine names) whose first-run settings import ran.
    #[serde(default)]
    settings_imported: BTreeSet<String>,
    /// Games whose v2 client started successfully at least once (S9).
    #[serde(default)]
    launched_once: BTreeSet<String>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl HomeState {
    fn load(paths: &AppPaths) -> Self {
        fsutil::read_limited(&paths.v2_home_state(), STATE_LIMIT)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Read, change and write back atomically.
    fn update(paths: &AppPaths, change: impl FnOnce(&mut Self)) -> io::Result<()> {
        let mut state = Self::load(paths);
        change(&mut state);
        let json = serde_json::to_vec_pretty(&state).map_err(io::Error::other)?;
        let path = paths.v2_home_state();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fsutil::atomic_write(&path, &json)
    }
}

/// The v2 client of `game` started successfully at least once.
pub fn launched_once(paths: &AppPaths, game: V2Game) -> bool {
    HomeState::load(paths)
        .launched_once
        .contains(game.machine_name())
}

/// After a Play: records that the v2 client started once, only for a v2 Play whose process
/// started (`result` ok). Returns whether it recorded it.
pub fn after_launch(
    paths: &AppPaths,
    route: &HomePath,
    game: V2Game,
    result: &Result<(), LaunchError>,
) -> bool {
    if route.v2_play().is_none() || result.is_err() {
        return false;
    }
    match HomeState::update(paths, |state| {
        state.launched_once.insert(game.machine_name().to_owned());
    }) {
        Ok(()) => true,
        Err(error) => {
            log::warning(
                AREA,
                &format!("Could not record the v2 client start: {error}"),
            );
            false
        }
    }
}

// ---- the legacy cleanup ----------------------------------------------------------------------

/// The once-only legacy cleanup (13.1 step 5) for the target's game, through `run`
/// (`updater::v2::cleanup::run_cleanup`): `None`, and `run` is not called, before the v2 client
/// started once or while a game process runs.
pub fn cleanup_if_due(
    paths: &AppPaths,
    retail: &Path,
    target: &Target,
    settings: &UpdaterSettings,
    today: NaiveDate,
    game_running: bool,
    run: impl FnOnce(&AppPaths, &CleanupInput<'_>) -> io::Result<CleanupOutcome>,
) -> io::Result<Option<CleanupOutcome>> {
    if game_running || !launched_once(paths, target.pointer.game) {
        return Ok(None);
    }
    let input = CleanupInput {
        retail,
        target,
        settings,
        launched_once: true,
        today,
    };
    run(paths, &input).map(Some)
}

/// One cleanup attempt after the v2 client started once (S9), off the UI thread: nothing while a
/// game runs ([`any_game_running`]); a writable retail folder is cleaned here; one that needs
/// administrator rights is cleaned through [`quarantine_elevated`] when `may_elevate` (the home
/// asks at most once per launcher run), after checking again that no game runs. Returns whether
/// the prompt was shown. Everything is logged.
pub fn cleanup_now(
    paths: &AppPaths,
    retail: &Path,
    target: &Target,
    settings: &UpdaterSettings,
    table: &dyn ProcessTable,
    may_elevate: bool,
    elevator: &dyn Elevator,
) -> bool {
    let today = chrono::Utc::now().date_naive();
    let running = any_game_running(table, paths);
    let outcome = cleanup_if_due(
        paths,
        retail,
        target,
        settings,
        today,
        running,
        cleanup::run_cleanup,
    );
    match outcome {
        Ok(Some(CleanupOutcome::NeedsElevation(request))) if may_elevate => {
            if any_game_running(table, paths) {
                return false;
            }
            let result = std::env::current_exe()
                .and_then(|exe| quarantine_elevated(paths, &request, &exe, elevator));
            match result {
                Ok(Some(record)) => log::info(
                    AREA,
                    &format!(
                        "Moved {} legacy file(s) to the quarantine ({} failed)",
                        record.moved.len(),
                        record.failed.len()
                    ),
                ),
                Ok(None) => {}
                Err(error) => log::warning(AREA, &format!("The elevated cleanup failed: {error}")),
            }
            true
        }
        Ok(Some(CleanupOutcome::NeedsElevation(request))) => {
            log::info(
                AREA,
                &format!(
                    "{} legacy file(s) need administrator rights to move; asked at the next start",
                    request.files.len()
                ),
            );
            false
        }
        Ok(Some(CleanupOutcome::Done(record))) => {
            log::info(
                AREA,
                &format!(
                    "Moved {} legacy file(s) to the quarantine ({} failed)",
                    record.moved.len(),
                    record.failed.len()
                ),
            );
            false
        }
        Ok(_) => false,
        Err(error) => {
            log::warning(AREA, &format!("The legacy cleanup failed: {error}"));
            false
        }
    }
}

/// The elevated cleanup through setup's administrator job batch (`--apply-jobs` with one job,
/// [`Job::QuarantineLegacyFiles`]): stages the helper copy, `jobs.json` and the request in a new
/// `Updates\quarantine-<token>\` folder, waits for the helper and records its result
/// (`cleanup::finish_elevated`). A declined prompt records nothing and leaves the files
/// (`Ok(None)`). The staging folder is deleted afterwards.
pub fn quarantine_elevated(
    paths: &AppPaths,
    request: &QuarantineRequest,
    current_exe: &Path,
    elevator: &dyn Elevator,
) -> io::Result<Option<CleanupRecord>> {
    let updates_root = prepare::updates_root(paths.local_root());
    let staging = updates_root.join(format!("quarantine-{}", fsutil::unique_token()));
    let result = (|| {
        let helper_dir = staging.join("helper");
        fs::create_dir_all(&helper_dir)?;
        let helper_exe = helper_dir.join(helper::HELPER_EXE);
        fs::copy(current_exe, &helper_exe)?;
        helper::write_jobs(&staging, &[Job::QuarantineLegacyFiles])?;
        cleanup::stage_request(&staging, request)?;
        let args = helper::apply_jobs_arguments(&staging, paths.override_root());
        log::info(
            AREA,
            &format!(
                "Starting the helper to move {} legacy file(s) (administrator permission)",
                request.files.len()
            ),
        );
        match elevator.launch_and_wait(&helper_exe, &args, &helper_dir) {
            Ok(code) => log::info(AREA, &format!("The cleanup helper exited with {code}")),
            Err(error) if error.raw_os_error() == Some(crate::eac::ERROR_CANCELLED) => {
                log::info(
                    AREA,
                    "Administrator permission was declined; the legacy files stay",
                );
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        cleanup::finish_elevated(paths, &staging, request)
    })();
    prepare::delete_staging(&updates_root, &staging);
    result
}

/// A game runs: a game-named process (`process::is_game_running`, which matches the v2 client
/// names `genonline_*` too) or any process from the AppData game folder of either game
/// (`process::game_client_running`). When the processes' paths cannot be listed, it counts as
/// running, so the cleanup waits.
pub fn any_game_running(table: &dyn ProcessTable, paths: &AppPaths) -> bool {
    if process::is_game_running(table) {
        return true;
    }
    match process::running_images() {
        Ok(images) => V2Game::ALL
            .into_iter()
            .any(|game| process::game_client_running(&images, paths, game)),
        Err(_) => true,
    }
}

// ---- start-up recovery -----------------------------------------------------------------------

/// What the recovery of one client folder did.
pub type ClientRecovery = (String, V2Game, Result<Recovery, String>);

/// Calls `recover` for every `client\<channel>\<game>` of [`CHANNELS`] and both games that
/// exists (its folder, its staging folder, its record or its earlier releases); a missing one is
/// skipped.
pub fn recover_clients(
    paths: &AppPaths,
    recover: &mut dyn FnMut(&ClientFolders) -> Result<Recovery, InstallError>,
) -> Vec<ClientRecovery> {
    let mut results = Vec::new();
    for channel in CHANNELS {
        let channel_dir = paths.client_folders().join(channel);
        if !channel_dir.is_dir() {
            continue;
        }
        for game in V2Game::ALL {
            let Ok(folders) = ClientFolders::new(paths, channel, game) else {
                continue;
            };
            let releases = channel_dir.join("releases").join(game.machine_name());
            let present = [
                folders.current(),
                folders.staging(),
                folders.record(),
                releases,
            ]
            .iter()
            .any(|path| path.exists());
            if present {
                let result = recover(&folders).map_err(|error| error.to_string());
                results.push((channel.to_owned(), game, result));
            }
        }
    }
    results
}

/// Start-up recovery (6.3 step 4, 6.4, 7.1) before the first check: the store and the pack
/// folders (`install::recover_at_startup`), then every existing client folder. Every result is
/// logged; nothing here blocks the start.
pub fn recover_at_startup(paths: &AppPaths) {
    match v2::recover_at_startup(paths) {
        Ok(report) if report.partial_packs > 0 => log::info(
            AREA,
            &format!(
                "Start-up recovery deleted {} interrupted pack build(s)",
                report.partial_packs
            ),
        ),
        Ok(_) => {}
        Err(error) => log::warning(AREA, &format!("Start-up recovery of the store: {error}")),
    }
    let store = ObjectStore::new(paths);
    for (channel, game, result) in recover_clients(paths, &mut |folders| folders.recover(&store)) {
        let name = format!("{channel} {}", game.machine_name());
        match result {
            Ok(Recovery::Intact | Recovery::NoClient) => {}
            Ok(recovery) => log::info(AREA, &format!("Recovered the {name} client: {recovery:?}")),
            Err(error) => log::warning(AREA, &format!("Recovery of the {name} client: {error}")),
        }
    }
}

// ---- messages --------------------------------------------------------------------------------

/// Why a v2 update did not finish.
#[derive(Debug)]
pub enum V2UpdateError {
    /// The check before it was not valid.
    Check(Outcome),
    Install(InstallError),
}

/// The home's message for an install failure, through the legacy update's texts.
pub fn install_error_text(error: &InstallError, language: Language) -> String {
    let other = |detail: String| UpdateError::Io(io::Error::other(detail));
    let as_update = match error {
        InstallError::Integrity(detail) => UpdateError::Verification(detail.clone()),
        InstallError::Unreachable(detail) => UpdateError::Download(detail.clone()),
        InstallError::Unsafe(detail) => UpdateError::UnsafePath(detail.clone()),
        InstallError::GameRunning => UpdateError::GameRunning,
        InstallError::Cancelled => UpdateError::Cancelled,
        InstallError::DiskFull(detail) => UpdateError::DiskFull(detail.clone()),
        InstallError::Missing(_) | InstallError::NotComplete | InstallError::Io(_) => {
            other(error.to_string())
        }
    };
    text::update_error_text(&as_update, language)
}

/// The home events for a failed v2 update: cancelled goes back to the offer; a check that is
/// not valid fails like the check would (a too-old launcher also sends `LauncherTooOld`).
pub fn update_failure_events(error: &V2UpdateError, language: Language) -> Vec<Event> {
    let failed = |message: String| Event::UpdateFailed {
        message,
        cancelled: false,
    };
    match error {
        V2UpdateError::Install(InstallError::Cancelled) => vec![Event::UpdateFailed {
            message: String::new(),
            cancelled: true,
        }],
        V2UpdateError::Install(error) => vec![failed(install_error_text(error, language))],
        V2UpdateError::Check(Outcome::Invalid(_)) => {
            vec![failed(text::update_unverified_text(language))]
        }
        V2UpdateError::Check(Outcome::LauncherTooOld(_)) => vec![
            Event::UpdateFailed {
                message: String::new(),
                cancelled: true,
            },
            Event::LauncherTooOld,
        ],
        V2UpdateError::Check(_) => vec![failed(text::update_error_text(
            &UpdateError::ManifestUnavailable(String::new()),
            language,
        ))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::v2::{
        Description, ObjectReport, PackInstalled, PackPin, PackRecord, PackRelease,
        adopt::tests::target,
    };
    use std::cell::Cell;

    fn sandbox() -> (tempfile::TempDir, AppPaths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        (dir, paths)
    }

    fn profile(channel: &str) -> ActiveProfile {
        ActiveProfile {
            id: "official-generalsmd".into(),
            channel: channel.into(),
            file: PathBuf::from(r"C:\profiles\official-generalsmd.json"),
        }
    }

    fn described() -> Description {
        Description {
            schema_version: 1,
            requires_launcher: "1.0.0".into(),
            anticheat_interface: 1,
            providers: vec!["genonline_eos".into()],
        }
    }

    #[test]
    fn the_path_follows_the_switch_the_gate_and_a_missing_client() {
        let all = [
            DescribeOutcome::Described(described()),
            DescribeOutcome::NoClient,
            DescribeOutcome::Old,
            DescribeOutcome::Failed("timeout".into()),
        ];
        // Not enabled: legacy whatever the client says (and whatever the gate says).
        for describe in &all {
            for gate in [
                Gate::Legacy,
                Gate::V2(described()),
                Gate::LauncherTooOld("9".into()),
            ] {
                assert_eq!(
                    decide(false, describe, &gate, profile("live")),
                    HomePath::Legacy
                );
            }
        }
        // Enabled: the gate decides.
        let v2 = decide(
            true,
            &DescribeOutcome::Described(described()),
            &Gate::V2(described()),
            profile("test"),
        );
        assert_eq!(v2, HomePath::V2(profile("test")));
        assert!(v2.runs_v2_check());
        assert_eq!(v2.v2_play(), Some(&profile("test")));
        assert_eq!(
            decide(
                true,
                &DescribeOutcome::Described(described()),
                &Gate::LauncherTooOld("2026.11.0".into()),
                profile("live"),
            ),
            HomePath::LauncherTooOld("2026.11.0".into())
        );
        // No client yet: the first v2 install, Play stays legacy.
        let first = decide(
            true,
            &DescribeOutcome::NoClient,
            &Gate::Legacy,
            profile("live"),
        );
        assert_eq!(first, HomePath::FirstInstall(profile("live")));
        assert!(first.runs_v2_check());
        assert_eq!(first.v2_play(), None);
        // An old client or a failed describe: legacy.
        for describe in [DescribeOutcome::Old, DescribeOutcome::Failed("x".into())] {
            let path = decide(true, &describe, &Gate::Legacy, profile("live"));
            assert_eq!(path, HomePath::Legacy);
            assert!(!path.runs_v2_check());
        }
    }

    #[test]
    fn the_active_profile_gives_the_channel_and_falls_back_to_the_official_one() {
        let (_dir, paths) = sandbox();
        let mut launcher = LauncherSettingsFile::default();
        // No profile files yet: official, live.
        let official = active_profile(&paths, &launcher, Game::ZeroHour);
        assert_eq!(official.id, "official-generalsmd");
        assert_eq!(official.channel, "live");
        assert_eq!(
            official.file,
            paths.profiles().join("official-generalsmd.json")
        );
        // The test built-in chosen: its channel.
        profiles::write_builtins(&paths.profiles(), Game::ZeroHour, &[]).unwrap();
        launcher.set_active_profile("generalsmd", Some("test-generalsmd"));
        let test = active_profile(&paths, &launcher, Game::ZeroHour);
        assert_eq!(
            (test.id.as_str(), test.channel.as_str()),
            ("test-generalsmd", "test")
        );
        // A chosen profile that does not exist: the official one.
        launcher.set_active_profile("generalsmd", Some("player-generalsmd-9"));
        let fallback = active_profile(&paths, &launcher, Game::ZeroHour);
        assert_eq!(
            (fallback.id.as_str(), fallback.channel.as_str()),
            ("official-generalsmd", "live")
        );
    }

    #[test]
    fn every_check_outcome_maps_to_its_home_event() {
        let valid = Outcome::Valid(Box::new(target(&[("a.dll", b"a")], &[("b.big", b"bb")])));
        let language = Language::English;
        assert_eq!(
            check_event(&valid, |_| true, language),
            Some(Event::UpdateChecked(Some(Offer {
                version: "c1".into(),
                size: 3,
                repair: false,
            })))
        );
        assert_eq!(
            check_event(&valid, |_| false, language),
            Some(Event::UpdateChecked(None))
        );
        for offline in [
            Outcome::Unreachable("dns".into()),
            Outcome::Stale("expired".into()),
        ] {
            assert_eq!(
                check_event(&offline, |_| unreachable!(), language),
                Some(Event::UpdateCheckFailed)
            );
        }
        assert_eq!(
            check_event(
                &Outcome::Invalid("bad signature".into()),
                |_| unreachable!(),
                language
            ),
            Some(Event::UpdateCheckInvalid {
                message: text::update_unverified_text(language),
            })
        );
        assert_eq!(
            check_event(
                &Outcome::LauncherTooOld("9".into()),
                |_| unreachable!(),
                language
            ),
            Some(Event::LauncherTooOld)
        );
        assert_eq!(
            check_event(&Outcome::NotConfigured, |_| unreachable!(), language),
            None
        );
    }

    #[test]
    fn nothing_installed_needs_an_update() {
        let (_dir, paths) = sandbox();
        assert!(update_needed(&paths, &target(&[("a.dll", b"a")], &[])));
        assert!(first_install(&paths, &target(&[], &[])));
    }

    /// `target` with a `community_patch` pack (pointer `mandatory` as given) below
    /// `generals_online`.
    fn with_community_patch(mandatory: bool) -> Target {
        let mut target = target(&[("a.dll", b"a")], &[("b.big", b"b")]);
        let mut patch: PackRelease = target.packs[0].clone();
        patch.name = COMMUNITY_PATCH.into();
        patch.id = "cp1".into();
        patch.mandatory = mandatory;
        target.packs.insert(0, patch);
        target.pointer.packs.insert(
            0,
            PackPin {
                name: COMMUNITY_PATCH.into(),
                id: "cp1".into(),
                sha256: target.pointer.packs[0].sha256.clone(),
                mandatory,
            },
        );
        target
    }

    fn installed(target: &Target, previous: Option<&str>) -> TargetInstalled {
        TargetInstalled {
            client: Installed {
                id: target.client.id.clone(),
                manifest_sha256: target.pointer.client.sha256.clone(),
            },
            previous_client: None,
            swapped: true,
            packs: target
                .packs
                .iter()
                .map(|pack| PackInstalled {
                    name: pack.name.clone(),
                    record: PackRecord {
                        id: pack.id.clone(),
                        sha256: pack.manifest_sha256.clone(),
                        folder: pack.id.clone(),
                        variant: None,
                        options: Vec::new(),
                    },
                    previous: previous.map(|folder| PackRecord {
                        id: folder.into(),
                        sha256: pack.manifest_sha256.clone(),
                        folder: folder.into(),
                        variant: None,
                        options: Vec::new(),
                    }),
                })
                .collect(),
            objects: ObjectReport::default(),
        }
    }

    fn pack_folder(paths: &AppPaths, name: &str, folder: &str) -> String {
        PackFolders::new(paths, V2Game::ZeroHour, name)
            .unwrap()
            .folder(folder)
            .to_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn the_built_in_profiles_are_written_after_an_install() {
        let (_dir, paths) = sandbox();
        let target = target(&[("a.dll", b"a")], &[("b.big", b"b")]);
        let done = after_install(&paths, &target, &installed(&target, None));
        assert!(done.builtins);
        for id in ["official-generalsmd", "test-generalsmd"] {
            let profile = profiles::load(&paths.profiles(), id).unwrap().unwrap();
            assert!(profile.builtin);
            assert_eq!(profile.packs.len(), 1);
            assert_eq!(profile.packs[0].id, GENERALS_ONLINE);
            assert_eq!(profile.packs[0].tier, Tier::GeneralsOnline);
            assert_eq!(
                profile.packs[0].folder,
                pack_folder(&paths, GENERALS_ONLINE, "g1")
            );
        }
    }

    #[test]
    fn a_changed_pack_folder_is_rewritten_in_player_profiles() {
        let (_dir, paths) = sandbox();
        let target = target(&[("a.dll", b"a")], &[("b.big", b"b")]);
        let dir = paths.profiles();
        // A player profile from the previous release.
        let old = installed(&target, Some("g0"));
        let mut previous = old.clone();
        for pack in &mut previous.packs {
            pack.record = pack.previous.clone().unwrap();
            pack.previous = None;
        }
        after_install(&paths, &target, &previous);
        let (player, _) = profiles::duplicate(&dir, "official-generalsmd", "Mine", &[]).unwrap();
        let done = after_install(&paths, &target, &old);
        assert!(done.rewritten.contains(&player), "{:?}", done.rewritten);
        let profile = profiles::load(&dir, &player).unwrap().unwrap();
        assert_eq!(
            profile.packs[0].folder,
            pack_folder(&paths, GENERALS_ONLINE, "g1")
        );
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    const PATCH_OFF: &str = r#"{"plugins":{"anticheat":"easyanticheat"},"data_packs":{"use_community_data_patch":false}}"#;

    #[test]
    fn the_first_run_settings_import_runs_once() {
        let (_dir, paths) = sandbox();
        write(&paths.settings_json(), r#"{"camera":{"min_height":5}}"#);
        let target = target(&[("a.dll", b"a")], &[("b.big", b"b")]);
        let first = after_install(&paths, &target, &installed(&target, None));
        let run = first
            .first_run
            .expect("the import runs on the first install");
        assert!(
            run.import
                .unwrap()
                .imported
                .contains(&"camera.min_height".to_owned())
        );
        let client: Value =
            serde_json::from_slice(&fs::read(paths.client_json()).unwrap()).unwrap();
        assert_eq!(client["camera"]["min_height"], 5);
        // A later install does not import again.
        fs::remove_file(paths.client_json()).unwrap();
        let again = after_install(&paths, &target, &installed(&target, None));
        assert!(again.first_run.is_none());
        assert!(!paths.client_json().exists());
        // The official profile is active.
        let launcher = read_launcher_json(&paths);
        assert_eq!(
            profiles::active_profile_id(&launcher, Game::ZeroHour),
            "official-generalsmd"
        );
    }

    #[test]
    fn the_imported_profile_is_made_only_when_the_patch_was_off_and_not_mandatory() {
        // Off, optional pack: "Imported settings" with the patch off, made active.
        let (_dir, paths) = sandbox();
        write(&paths.settings_json(), PATCH_OFF);
        let patched = with_community_patch(false);
        let run = after_install(&paths, &patched, &installed(&patched, None))
            .first_run
            .unwrap();
        let id = run.imported_profile.expect("an imported profile");
        let profile = profiles::load(&paths.profiles(), &id).unwrap().unwrap();
        assert_eq!(profile.name, IMPORTED_PROFILE_NAME);
        assert!(!profile.builtin);
        let patch = profile
            .packs
            .iter()
            .find(|p| p.id == COMMUNITY_PATCH)
            .unwrap();
        assert!(!patch.enabled);
        assert_eq!(
            profiles::active_profile_id(&read_launcher_json(&paths), Game::ZeroHour),
            id
        );

        // Off, but the pointer marks the patch mandatory: none, official active.
        let (_dir, paths) = sandbox();
        write(&paths.settings_json(), PATCH_OFF);
        let patched = with_community_patch(true);
        let run = after_install(&paths, &patched, &installed(&patched, None))
            .first_run
            .unwrap();
        assert_eq!(run.imported_profile, None);
        assert_eq!(profiles::list(&paths.profiles()).unwrap().0.len(), 2);
        assert_eq!(
            profiles::active_profile_id(&read_launcher_json(&paths), Game::ZeroHour),
            "official-generalsmd"
        );

        // Off, but the game has no community patch pack: none.
        let (_dir, paths) = sandbox();
        write(&paths.settings_json(), PATCH_OFF);
        let plain = target(&[("a.dll", b"a")], &[("b.big", b"b")]);
        let run = after_install(&paths, &plain, &installed(&plain, None))
            .first_run
            .unwrap();
        assert_eq!(run.imported_profile, None);

        // On: none.
        let (_dir, paths) = sandbox();
        write(
            &paths.settings_json(),
            r#"{"data_packs":{"use_community_data_patch":true}}"#,
        );
        let patched = with_community_patch(false);
        let run = after_install(&paths, &patched, &installed(&patched, None))
            .first_run
            .unwrap();
        assert_eq!(run.imported_profile, None);
        assert_eq!(profiles::list(&paths.profiles()).unwrap().0.len(), 2);
    }

    #[test]
    fn launched_once_is_set_only_after_a_successful_v2_start() {
        let (_dir, paths) = sandbox();
        let v2 = HomePath::V2(profile("live"));
        let failed: Result<(), LaunchError> = Err(LaunchError::ExecutableMissing(
            "genonline_zerohour.exe".into(),
        ));
        assert!(!after_launch(&paths, &v2, V2Game::ZeroHour, &failed));
        assert!(!launched_once(&paths, V2Game::ZeroHour));
        // A legacy (or first-install) Play never counts.
        for route in [HomePath::Legacy, HomePath::FirstInstall(profile("live"))] {
            assert!(!after_launch(&paths, &route, V2Game::ZeroHour, &Ok(())));
        }
        assert!(!launched_once(&paths, V2Game::ZeroHour));
        assert!(after_launch(&paths, &v2, V2Game::ZeroHour, &Ok(())));
        assert!(launched_once(&paths, V2Game::ZeroHour));
        assert!(!launched_once(&paths, V2Game::Generals));
    }

    #[test]
    fn the_cleanup_waits_for_launched_once_and_for_no_game_running() {
        let (dir, paths) = sandbox();
        let settings = UpdaterSettings::load().unwrap();
        let target = target(&[("a.dll", b"a")], &[]);
        let today = NaiveDate::from_ymd_opt(2026, 11, 17).unwrap();
        let called = Cell::new(0);
        let run = |_: &AppPaths, input: &CleanupInput<'_>| {
            called.set(called.get() + 1);
            assert!(input.launched_once);
            Ok(CleanupOutcome::NotYet)
        };
        // Before the v2 client started once: not called.
        let outcome = cleanup_if_due(&paths, dir.path(), &target, &settings, today, false, run);
        assert_eq!(outcome.unwrap(), None);
        assert_eq!(called.get(), 0);
        after_launch(
            &paths,
            &HomePath::V2(profile("live")),
            V2Game::ZeroHour,
            &Ok(()),
        );
        // A game runs: not called.
        let outcome = cleanup_if_due(&paths, dir.path(), &target, &settings, today, true, run);
        assert_eq!(outcome.unwrap(), None);
        assert_eq!(called.get(), 0);
        // Started once and nothing runs: called.
        let outcome = cleanup_if_due(&paths, dir.path(), &target, &settings, today, false, run);
        assert_eq!(outcome.unwrap(), Some(CleanupOutcome::NotYet));
        assert_eq!(called.get(), 1);
    }

    #[test]
    fn start_up_recovery_visits_each_existing_client_folder_only() {
        let (_dir, paths) = sandbox();
        let client = paths.client_folders();
        fs::create_dir_all(client.join("live").join("zerohour")).unwrap();
        write(&client.join("dev").join("generals.json"), "{}");
        fs::create_dir_all(client.join("test")).unwrap();
        fs::create_dir_all(client.join("test").join(".generals-new")).unwrap();
        // Not a known channel: skipped.
        fs::create_dir_all(client.join("other").join("zerohour")).unwrap();
        let mut visited = Vec::new();
        let results = recover_clients(&paths, &mut |folders| {
            visited.push(folders.current());
            Ok(Recovery::Intact)
        });
        let mut seen: Vec<(String, V2Game)> =
            results.iter().map(|(c, g, _)| (c.clone(), *g)).collect();
        seen.sort();
        assert_eq!(
            seen,
            vec![
                ("dev".to_owned(), V2Game::Generals),
                ("live".to_owned(), V2Game::ZeroHour),
                ("test".to_owned(), V2Game::Generals),
            ]
        );
        assert_eq!(visited.len(), 3);
        // Nothing exists: nothing is visited.
        let (_dir, empty) = sandbox();
        assert!(recover_clients(&empty, &mut |_| unreachable!()).is_empty());
    }

    /// Declines the prompt.
    struct Declining;
    impl Elevator for Declining {
        fn launch(&self, _: &Path, _: &[std::ffi::OsString], _: &Path) -> io::Result<()> {
            unreachable!()
        }
        fn launch_and_wait(
            &self,
            _: &Path,
            args: &[std::ffi::OsString],
            _: &Path,
        ) -> io::Result<i32> {
            assert_eq!(args[0], helper::APPLY_JOBS);
            Err(io::Error::from_raw_os_error(crate::eac::ERROR_CANCELLED))
        }
    }

    #[test]
    fn a_declined_cleanup_prompt_records_nothing_and_leaves_no_staging() {
        let (dir, paths) = sandbox();
        let exe = dir.path().join("launcher.exe");
        fs::write(&exe, "exe").unwrap();
        let request = QuarantineRequest {
            game: "zerohour".into(),
            retail: dir.path().join("retail"),
            date: "2026-11-17".into(),
            files: vec!["a.dll".into()],
        };
        assert_eq!(
            quarantine_elevated(&paths, &request, &exe, &Declining).unwrap(),
            None
        );
        assert_eq!(cleanup::record(&paths, V2Game::ZeroHour), None);
        let updates = prepare::updates_root(paths.local_root());
        assert_eq!(fs::read_dir(&updates).unwrap().count(), 0);
    }
}
