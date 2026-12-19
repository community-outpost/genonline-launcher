//! The one-time removal of what the old Generals Online client left behind: its files in the
//! game folder, its folders in the user data folder, its Easy Anti-Cheat product, and the move of
//! its screenshots. It also leaves the `genonline` link to the client folder.
//!
//! Each step is idempotent and recorded per game in `cleanup.json` once it finished. A step that
//! fails is logged and retried on the next run, and nothing here ever blocks starting the game.
//! Retail files, GenTool's `d3d8.dll`, every `genonline_*` file and the Maps folder are never
//! touched.

use crate::{
    anticheat::eac,
    game::{
        detect::Game,
        inventory::{self, INSTALL_ROOT},
        paths::AppPaths,
    },
    platform::{fsutil, log},
    settings::{
        client,
        ini::IniDocument,
        json::{is_built_in_anticheat_value, is_easy_anticheat_value},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

pub const AREA: &str = "Cleanup";

/// The old client's files that no other program uses, so they go from every folder.
const ALWAYS_FILES: [&str; 2] = ["GeneralsOnline.exe", "EAC_LaunchGeneralsOnline.exe"];
/// The DLL the old client injected and its settings, in the folder of either game.
const DXWRAPPER_FILES: [&str; 2] = ["dxwrapper_go.dll", "dxwrapper_go.ini"];
/// The setup that the old product's uninstall may still need.
const EAC_SETUP: &str = "EasyAntiCheat_EOS_Setup.exe";
/// Names that other programs also ship, so they go only from a folder with a legacy marker.
const MARKED_FILES: [&str; 17] = [
    "abseil_dll.dll",
    "cacert.pem",
    "crashpad_handler.exe",
    "discord-rpc.dll",
    "EOSSDK-Win32-Shipping.dll",
    "GameNetworkingSockets.dll",
    "gamespy.dll",
    "libcrypto-3.dll",
    "libcurl.dll",
    "libprotobuf.dll",
    "libssl-3.dll",
    "patchdata.json",
    "sentry.dll",
    "VC_redist.x86.exe",
    "windowsdesktop-runtime-9.0.6-win-x86.exe",
    "xaudio2_9redist.dll",
    "zlib1.dll",
];
const ANTICHEAT_FOLDER: &str = "EasyAntiCheat";
const MARKED_FOLDERS: [&str; 2] = [r"plugins\easyanticheat", r"plugins\goanticheat"];
/// The old updater's markers, removed last.
const VERSION_FILE: &str = ".generalsonline-version";
/// Files that stay even when the old updater listed them.
const PROTECTED_FILES: [&str; 4] = ["binkw32.dll", "d3d8.dll", "d3d8.cfg", "dbghelp.dll"];
/// The old client's folders in the user data folder and in Documents.
const DATA_FOLDERS: [&str; 3] = [
    "GeneralsOnlineCrashData",
    "GeneralsOnlineGameData",
    "GeneralsOnline",
];
const OLD_SETTINGS_FILES: [&str; 3] = ["settings.json", "credentials.json", "GeneralsOnline.log"];
/// What the old client's in-game updater downloaded into its settings folder (the setup of the new
/// launcher), which keeps that folder from ever being empty.
const OLD_SETTINGS_FOLDERS: [&str; 1] = ["Update"];

/// Whether a running process (name without `.exe`) is the old client: its launcher
/// `GeneralsOnline`, its game `GeneralsOnlineZH` or `GeneralsOnlineZH_60`, or its Easy
/// Anti-Cheat bootstrapper. While one runs, its files are in use and it writes its log again on
/// exit, so the cleanup waits for a later start.
pub fn is_old_client_process(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("generalsonline") || lower == "eac_launchgeneralsonline"
}

/// Whether an old client runs. A process list that cannot be read counts as running.
pub fn old_client_running(table: &dyn crate::game::launch::ProcessTable) -> bool {
    table.processes().map_or(true, |all| {
        all.iter()
            .any(|process| is_old_client_process(&process.name))
    })
}
/// The settings.json keys that carry over to settings.client.json under the same name.
const CARRIED_SETTINGS: [&[&str]; 5] = [
    &["camera", "min_height"],
    &["camera", "max_height_only_when_lobby_host"],
    &["chat", "duration_seconds_until_fade_out"],
    &["render", "limit_framerate"],
    &["render", "fps_limit"],
];
/// Options.ini keys that only the Generals Online client reads, and where they go.
const OBSERVER_KEYS: [(&str, &str, bool); 5] = [
    ("ObserverStatsFontSize", "stats_font_size", false),
    (
        "ObserverNotificationFontSize",
        "notification_font_size",
        false,
    ),
    (
        "ObserverNotificationSpecialPowerUsage",
        "notification_special_power_usage",
        true,
    ),
    (
        "ObserverNotificationSpecialPowerPurchase",
        "notification_special_power_purchase",
        true,
    ),
    (
        "ObserverNotificationMilestone",
        "notification_milestone",
        true,
    ),
];
const REMOVED_OPTIONS_KEYS: [&str; 6] = [
    "ObserverStatsFontSize",
    "ObserverNotificationFontSize",
    "ObserverNotificationSpecialPowerUsage",
    "ObserverNotificationSpecialPowerPurchase",
    "ObserverNotificationMilestone",
    "SendDelay",
];
const SCREENSHOTS_OLD: &str = "GeneralsOnlineScreenshots";
const SCREENSHOTS: &str = "Screenshots";
pub const LINK_NAME: &str = "genonline.lnk";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    EasyAntiCheat,
    Files,
    Dxwrapper,
    Data,
    Preferences,
    Settings,
    OptionsIni,
    Screenshots,
    Link,
    /// The folder access prompt was shown, whatever the answer.
    Grant,
    /// The settings folder once more, after [`Step::Settings`] ran: an old client that still ran
    /// then wrote its log again, and the updater's download was not removed at all before.
    Leftovers,
}

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::EasyAntiCheat => "easy_anticheat",
            Step::Files => "files",
            Step::Dxwrapper => "dxwrapper",
            Step::Data => "data",
            Step::Preferences => "preferences",
            Step::Settings => "settings",
            Step::OptionsIni => "options_ini",
            Step::Screenshots => "screenshots",
            Step::Link => "link",
            Step::Grant => "grant",
            Step::Leftovers => "leftovers",
        }
    }
}

/// Whether this process can create and delete a file in `folder`, which is what the steps in a
/// game folder need.
pub fn can_write_in(folder: &Path) -> bool {
    let probe = folder.join(".genonline-write-probe");
    let created = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok();
    created && fs::remove_file(&probe).is_ok()
}

fn game_key(game: Game) -> &'static str {
    match game {
        Game::ZeroHour => "zero_hour",
        Game::Generals => "generals",
    }
}

/// `cleanup.json`: the steps that finished, per game.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    #[serde(default)]
    done: BTreeMap<String, BTreeSet<String>>,
}

impl Record {
    /// A missing or malformed record is an empty one, so every step runs again.
    fn load(path: &Path) -> Self {
        crate::platform::state_file::read(path, 64 * 1024)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn is_done(&self, game: Game, step: Step) -> bool {
        self.done
            .get(game_key(game))
            .is_some_and(|steps| steps.contains(step.name()))
    }

    fn mark(&mut self, game: Game, step: Step) {
        self.done
            .entry(game_key(game).to_owned())
            .or_default()
            .insert(step.name().to_owned());
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        crate::platform::state_file::write(path, &json)
    }
}

/// What the cleanup needs from the machine besides files, so tests never touch it.
pub trait Machine {
    /// Writes a shell link at `link` that points at `target`.
    fn write_link(&self, link: &Path, target: &Path) -> io::Result<()>;
    /// Uninstalls the old client's Easy Anti-Cheat product. Nothing runs elevated when the
    /// product is not registered.
    fn remove_old_anticheat_product(&self, folder: &Path) -> Result<(), String>;
    /// Whether this process can create and delete a file in `folder`.
    fn can_write(&self, folder: &Path) -> bool;
    /// Runs the elevated helper's folder access job for `game`, which gives the Users group
    /// Modify on the game folder Windows recorded at install.
    fn grant_folder_access(&self, game: Game) -> Result<(), String>;
    /// Whether the old client runs ([`old_client_running`]).
    fn old_client_running(&self) -> bool;
}

/// The game folders the cleanup works in. A game without a folder is left for a later run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Folders<'a> {
    pub zero_hour: Option<&'a Path>,
    pub generals: Option<&'a Path>,
}

/// Runs every step that is not recorded as done and records the ones that finish.
pub fn run(paths: &AppPaths, folders: Folders<'_>, machine: &dyn Machine) {
    if machine.old_client_running() {
        log::info(
            AREA,
            "The old client runs, so its files stay until the next start",
        );
        return;
    }
    let record_path = paths.cleanup_record();
    let mut record = Record::load(&record_path);
    let record = &mut record;
    let zero_hour_data = paths.documents_data();
    let generals_data = paths
        .for_game(Game::Generals)
        .documents_data()
        .to_path_buf();
    let documents = zero_hour_data.parent();
    if let Some(folder) = folders.zero_hour {
        let game = Game::ZeroHour;
        attempt(record, &record_path, game, Step::EasyAntiCheat, &mut || {
            machine.remove_old_anticheat_product(folder)
        });
        let setup_removable = record.is_done(game, Step::EasyAntiCheat);
        let pending = [Step::Files, Step::Dxwrapper];
        ask_for_write_access(record, &record_path, game, folder, &pending, machine);
        attempt(record, &record_path, game, Step::Files, &mut || {
            remove_client_files(folder, setup_removable)
        });
        attempt(record, &record_path, game, Step::Dxwrapper, &mut || {
            remove_dxwrapper(folder)
        });
        attempt(record, &record_path, game, Step::Data, &mut || {
            remove_data_folders(zero_hour_data, documents)
        });
        attempt(record, &record_path, game, Step::Screenshots, &mut || {
            move_screenshots(zero_hour_data, documents)
        });
        attempt(record, &record_path, game, Step::Link, &mut || {
            link_to_client(machine, zero_hour_data, paths.local_root(), true)
        });
    }
    if let Some(folder) = folders.generals {
        let game = Game::Generals;
        ask_for_write_access(
            record,
            &record_path,
            game,
            folder,
            &[Step::Dxwrapper],
            machine,
        );
        attempt(record, &record_path, game, Step::Dxwrapper, &mut || {
            remove_dxwrapper(folder)
        });
        attempt(record, &record_path, game, Step::Link, &mut || {
            link_to_client(machine, &generals_data, paths.local_root(), false)
        });
    }
}

/// The part of the cleanup that moves the player's own settings, which runs before the launcher
/// reads them: the preference files move to the client folder, settings.json and the observer
/// keys of Options.ini move into settings.client.json. Nothing runs while the game runs.
pub fn run_settings(paths: &AppPaths, game_running: bool) {
    if game_running {
        return;
    }
    let record_path = paths.cleanup_record();
    let mut record = Record::load(&record_path);
    let record = &mut record;
    let client = paths.client_json();
    for game in [Game::ZeroHour, Game::Generals] {
        let game_paths = paths.for_game(game);
        let target = paths.local_root().join(game_key(game).replace('_', ""));
        attempt(record, &record_path, game, Step::Preferences, &mut || {
            move_preferences(&game_paths, &target)
        });
        // The old folder is only cleaned out once the preference files are safe.
        let moved = record.is_done(game, Step::Preferences);
        attempt(record, &record_path, game, Step::Settings, &mut || {
            if !moved {
                return Err("the preference files are not moved yet".to_owned());
            }
            let folder = game_paths.game_data_dir();
            if game == Game::ZeroHour {
                carry_settings(&folder, &client)?;
            }
            remove_old_settings(&folder)
        });
        // Only after the settings step, so its moves and carry-over always come first.
        if record.is_done(game, Step::Settings) {
            let folder = game_paths.game_data_dir();
            attempt(record, &record_path, game, Step::Leftovers, &mut || {
                remove_old_settings(&folder)
            });
        }
        attempt(record, &record_path, game, Step::OptionsIni, &mut || {
            migrate_options_ini(&game_paths.options_ini(), &client)
        });
    }
}

/// The files the new client keeps in its folder of the game: the preference files and the
/// ladders.
fn is_preference_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".ini")
        && [
            "qmpref",
            "custompref",
            "gsmiscpref",
            "ignorepref",
            "ladders",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// Moves `from` to `to` unless `to` exists, and returns whether it moved.
fn move_file(from: &Path, to: &Path) -> io::Result<bool> {
    if fs::symlink_metadata(to).is_ok() {
        return Ok(false);
    }
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::rename(from, to).or_else(|_| fs::copy(from, to).and_then(|_| fs::remove_file(from)))?;
    Ok(true)
}

/// Moves the preference files of the game's `GeneralsOnlineData` and its `mapcache.json` into
/// `target`. A file that already exists there stays untouched and its source stays where it is,
/// except `mapcache.json`, which is only a cache and goes.
fn move_preferences(paths: &AppPaths, target: &Path) -> Result<(), String> {
    let mut failed = Vec::new();
    if let Ok(entries) = fs::read_dir(paths.game_data_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_preference_file(&name)
                && entry.file_type().is_ok_and(|kind| kind.is_file())
                && let Err(error) = move_file(&entry.path(), &target.join(&name))
            {
                failed.push(format!("{name}: {error}"));
            }
        }
    }
    let cache = paths.documents_data().join("Maps").join("mapcache.json");
    if cache.is_file() {
        match move_file(&cache, &target.join("mapcache.json")) {
            Ok(true) => {}
            Ok(false) => {
                if let Err(error) = fs::remove_file(&cache) {
                    failed.push(format!("mapcache.json: {error}"));
                }
            }
            Err(error) => failed.push(format!("mapcache.json: {error}")),
        }
    }
    failures(failed)
}

/// Writes `entries` into settings.client.json and returns an error when the file cannot be
/// edited. A damaged file is kept as a backup first, and a newer one is left alone.
fn save_to_client(client: &Path, entries: &[(Vec<String>, Value)]) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    if client::prepare_for_edit(client).map_err(|e| e.to_string())?
        == client::ClientJsonState::Newer
    {
        return Err("settings.client.json is from a newer version".to_owned());
    }
    let keys: Vec<Vec<&str>> = entries
        .iter()
        .map(|(path, _)| path.iter().map(String::as_str).collect())
        .collect();
    let list: Vec<(&[&str], Value)> = keys
        .iter()
        .zip(entries)
        .map(|(path, (_, value))| (path.as_slice(), value.clone()))
        .collect();
    client::save_values(client, &list, false).map_err(|e| e.to_string())
}

fn path_of(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|key| (*key).to_owned()).collect()
}

/// Copies what the old settings.json held into settings.client.json where that has no value yet.
fn carry_settings(folder: &Path, client: &Path) -> Result<(), String> {
    let old = folder.join("settings.json");
    let parsed = fs::read(&old).ok().and_then(|bytes| {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()
    });
    if let Some(old_settings) = parsed {
        let at = |keys: &[&str]| {
            keys.iter()
                .try_fold(&old_settings, |v, k| v.get(*k))
                .cloned()
        };
        let mut wanted: Vec<(Vec<String>, Value)> = Vec::new();
        for keys in CARRIED_SETTINGS {
            wanted.extend(at(keys).map(|value| (path_of(keys), value)));
        }
        if let Some(Value::Object(social)) = at(&["social"]) {
            for (key, value) in social
                .iter()
                .filter(|(k, _)| k.starts_with("notification_"))
            {
                wanted.push((path_of(&["social", key]), value.clone()));
            }
        }
        wanted.retain(|(keys, _)| {
            let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
            client::read_value(client, &keys).is_none()
        });
        save_to_client(client, &wanted)?;
        let provider = at(&["plugins", "anticheat"]);
        if let Some(provider) = provider.as_ref().and_then(Value::as_str)
            && is_easy_anticheat_value(provider)
            && is_built_in_anticheat_value(&client::read_client_anticheat(client))
        {
            client::save_client_anticheat(client, provider).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Removes the old client's settings files, its updater's downloads, and the folder when nothing
/// else is left in it.
fn remove_old_settings(folder: &Path) -> Result<(), String> {
    let mut failed = Vec::new();
    for name in OLD_SETTINGS_FILES.into_iter().chain(OLD_SETTINGS_FOLDERS) {
        if let Err(error) = remove_entry(&folder.join(name)) {
            failed.push(format!("{name}: {error}"));
        }
    }
    // Only an empty folder goes.
    let _ = fs::remove_dir(folder);
    failures(failed)
}

/// Copies the observer keys of an Options.ini into settings.client.json where that has no value
/// yet, then removes them and `SendDelay` from the file and leaves every other line alone.
fn migrate_options_ini(options: &Path, client: &Path) -> Result<(), String> {
    let Ok(mut document) = IniDocument::read(options) else {
        return Ok(());
    };
    let values = document.values();
    let mut wanted: Vec<(Vec<String>, Value)> = Vec::new();
    for (key, name, boolean) in OBSERVER_KEYS {
        let Some(text) = values.get(key).map(str::trim) else {
            continue;
        };
        let value = if boolean {
            match text.to_ascii_lowercase().as_str() {
                "yes" | "true" => Value::Bool(true),
                "no" | "false" => Value::Bool(false),
                _ => continue,
            }
        } else {
            match text.parse::<i64>() {
                Ok(number) => Value::from(number),
                Err(_) => continue,
            }
        };
        if client::read_value(client, &["observer", name]).is_none() {
            wanted.push((path_of(&["observer", name]), value));
        }
    }
    save_to_client(client, &wanted)?;
    if document.remove(&REMOVED_OPTIONS_KEYS) {
        document.write(options).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Asks once per game for the folder access job when a step in `folder` is still open and the
/// folder refuses writes, as it does when setup never granted access. The prompt is recorded
/// whatever the answer, so a declined prompt does not come back at every start.
fn ask_for_write_access(
    record: &mut Record,
    record_path: &Path,
    game: Game,
    folder: &Path,
    steps: &[Step],
    machine: &dyn Machine,
) {
    if record.is_done(game, Step::Grant)
        || steps.iter().all(|&step| record.is_done(game, step))
        || machine.can_write(folder)
    {
        return;
    }
    match machine.grant_folder_access(game) {
        Ok(()) => log::info(
            AREA,
            &format!("Granted write access to the {} folder", game_key(game)),
        ),
        Err(error) => log::warning(
            AREA,
            &format!(
                "Write access to the {} folder was not granted: {error}",
                game_key(game)
            ),
        ),
    }
    record.mark(game, Step::Grant);
    if let Err(error) = record.save(record_path) {
        log::warning(AREA, &format!("Could not save the cleanup record: {error}"));
    }
}

/// Runs `work` unless `step` is recorded as done, and records it when it succeeds.
fn attempt(
    record: &mut Record,
    record_path: &Path,
    game: Game,
    step: Step,
    work: &mut dyn FnMut() -> Result<(), String>,
) {
    if record.is_done(game, step) {
        return;
    }
    match work() {
        Ok(()) => {
            record.mark(game, step);
            if let Err(error) = record.save(record_path) {
                log::warning(AREA, &format!("Could not save the cleanup record: {error}"));
            }
        }
        Err(message) => log::warning(
            AREA,
            &format!(
                "Cleanup step {} of {} failed and is retried at the next start: {message}",
                step.name(),
                game_key(game)
            ),
        ),
    }
}

fn failures(list: Vec<String>) -> Result<(), String> {
    if list.is_empty() {
        Ok(())
    } else {
        Err(list.join("; "))
    }
}

/// Removes one file or folder. A link is removed itself and never followed.
fn remove_entry(path: &Path) -> io::Result<()> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    if meta.is_dir() {
        if fsutil::is_reparse_point(path).unwrap_or(true) {
            fs::remove_dir(path)
        } else {
            fs::remove_dir_all(path)
        }
    } else {
        fs::remove_file(path)
    }
}

/// Removes the empty folders that a removed file leaves below `root`.
fn prune_empty(root: &Path, path: &Path) {
    let mut folder = path.parent();
    while let Some(dir) = folder.filter(|dir| *dir != root && dir.starts_with(root)) {
        if fs::remove_dir(dir).is_err() {
            break;
        }
        folder = dir.parent();
    }
}

fn is_client_launcher(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("generalsonlinezh") && lower.ends_with(".exe")
}

fn client_launchers(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| is_client_launcher(name))
                .collect()
        })
        .unwrap_or_default()
}

fn has_legacy_marker(folder: &Path) -> bool {
    folder.join(VERSION_FILE).exists()
        || folder.join(inventory::FILE_NAME).exists()
        || !client_launchers(folder).is_empty()
}

/// Whether the updater's record may not remove `path`, a path below the game folder.
fn is_protected(path: &str, keep_anticheat_folder: bool) -> bool {
    let lower = inventory::normalize_path(path).to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or_default();
    lower.split('/').any(|part| part.starts_with("genonline_"))
        || PROTECTED_FILES.contains(&name)
        || name.ends_with(".big")
        || lower == "maps"
        || lower.starts_with("maps/")
        || (keep_anticheat_folder && lower.starts_with("easyanticheat/"))
}

/// Removes the old client's files from `folder`: the fixed names, the shared names when a
/// legacy marker is there, and every file the updater's record lists. The markers go last, and
/// only when nothing else failed, so a retry still finds them. The Easy Anti-Cheat setup stays
/// until `setup_removable`, because the uninstall of the old product may need it.
fn remove_client_files(folder: &Path, setup_removable: bool) -> Result<(), String> {
    let mut failed = Vec::new();
    let remove = |relative: &str, failed: &mut Vec<String>| {
        if let Err(error) = remove_entry(&folder.join(relative)) {
            failed.push(format!("{relative}: {error}"));
        }
    };
    for name in ALWAYS_FILES {
        remove(name, &mut failed);
    }
    // A new client's own settings name its product, and its Easy Anti-Cheat folder stays.
    let keep_anticheat_folder = eac::product_id_in(folder).as_deref() == Some(eac::CLIENT_PRODUCT);
    if has_legacy_marker(folder) {
        for name in MARKED_FILES {
            remove(name, &mut failed);
        }
        if setup_removable {
            remove(EAC_SETUP, &mut failed);
        } else if folder.join(EAC_SETUP).exists() {
            failed.push(format!("{EAC_SETUP}: kept until the old product is gone"));
        }
        if !keep_anticheat_folder {
            remove(ANTICHEAT_FOLDER, &mut failed);
        }
        for name in MARKED_FOLDERS {
            remove(name, &mut failed);
        }
        // Only an empty folder goes.
        let _ = fs::remove_dir(folder.join("plugins"));
    }
    if let Some(record) = inventory::load(folder) {
        for entry in record
            .files
            .iter()
            .filter(|entry| entry.root.eq_ignore_ascii_case(INSTALL_ROOT))
            .filter(|entry| !is_protected(&entry.path, keep_anticheat_folder))
        {
            let Some(path) = inventory::try_resolve_relative_path(folder, &entry.path) else {
                continue;
            };
            match remove_entry(&path) {
                Ok(()) => prune_empty(folder, &path),
                Err(error) => failed.push(format!("{}: {error}", entry.path)),
            }
        }
    }
    if failed.is_empty() {
        let launchers = client_launchers(folder);
        let markers = launchers
            .iter()
            .map(String::as_str)
            .chain([VERSION_FILE, inventory::FILE_NAME]);
        for name in markers {
            remove(name, &mut failed);
        }
    }
    failures(failed)
}

/// Removes the DLL the old client injected and its settings.
fn remove_dxwrapper(folder: &Path) -> Result<(), String> {
    failures(
        DXWRAPPER_FILES
            .iter()
            .filter_map(|name| {
                remove_entry(&folder.join(name))
                    .err()
                    .map(|error| format!("{name}: {error}"))
            })
            .collect(),
    )
}

/// Removes the old client's folders from the user data folder and from Documents.
fn remove_data_folders(zero_hour_data: &Path, documents: Option<&Path>) -> Result<(), String> {
    let mut failed = Vec::new();
    for root in std::iter::once(zero_hour_data).chain(documents) {
        for name in DATA_FOLDERS {
            if let Err(error) = remove_entry(&root.join(name)) {
                failed.push(format!("{name}: {error}"));
            }
        }
    }
    failures(failed)
}

/// The first free name in `folder`: `name.png`, then `name (2).png`, `name (3).png`.
fn free_name(folder: &Path, wanted: &str) -> PathBuf {
    let path = Path::new(wanted);
    let stem = path
        .file_stem()
        .map_or_else(|| wanted.to_owned(), |s| s.to_string_lossy().into_owned());
    let extension = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut candidate = folder.join(wanted);
    let mut number = 2;
    while fs::symlink_metadata(&candidate).is_ok() {
        candidate = folder.join(format!("{stem} ({number}){extension}"));
        number += 1;
    }
    candidate
}

/// Moves the old client's screenshots into `Screenshots` of the user data folder, keeps both
/// files when a name is taken, and removes the emptied folder.
fn move_screenshots(zero_hour_data: &Path, documents: Option<&Path>) -> Result<(), String> {
    let target = zero_hour_data.join(SCREENSHOTS);
    let mut failed = Vec::new();
    for root in std::iter::once(zero_hour_data).chain(documents) {
        let source = root.join(SCREENSHOTS_OLD);
        let Ok(entries) = fs::read_dir(&source) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            let moved = fs::create_dir_all(&target).and_then(|()| {
                let to = free_name(&target, &entry.file_name().to_string_lossy());
                fs::rename(entry.path(), to)
            });
            if let Err(error) = moved {
                failed.push(format!("{}: {error}", entry.path().display()));
            }
        }
        // Stays when anything but a file is left in it.
        let _ = fs::remove_dir(&source);
    }
    failures(failed)
}

/// Creates the `genonline` link to the client folder in `data_folder` and leaves an existing one
/// alone. A folder that is not wanted and does not exist has nothing to hold the link.
fn link_to_client(
    machine: &dyn Machine,
    data_folder: &Path,
    client: &Path,
    create_folder: bool,
) -> Result<(), String> {
    if create_folder {
        fs::create_dir_all(data_folder).map_err(|error| error.to_string())?;
    } else if !data_folder.is_dir() {
        return Ok(());
    }
    let link = data_folder.join(LINK_NAME);
    if fs::symlink_metadata(&link).is_ok() {
        return Ok(());
    }
    machine
        .write_link(&link, client)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Fake {
        links: Mutex<Vec<(PathBuf, PathBuf)>>,
        eac_calls: Mutex<usize>,
        eac_fails: Mutex<usize>,
        writable: Mutex<bool>,
        grant_works: bool,
        grants: Mutex<Vec<Game>>,
        old_client: Mutex<bool>,
    }

    impl Fake {
        fn new(eac_fails: usize) -> Self {
            Self {
                links: Mutex::default(),
                eac_calls: Mutex::default(),
                eac_fails: Mutex::new(eac_fails),
                writable: Mutex::new(true),
                grant_works: true,
                grants: Mutex::default(),
                old_client: Mutex::new(false),
            }
        }

        fn read_only(grant_works: bool) -> Self {
            Self {
                writable: Mutex::new(false),
                grant_works,
                ..Self::new(0)
            }
        }
    }

    impl Machine for Fake {
        fn write_link(&self, link: &Path, target: &Path) -> io::Result<()> {
            fs::write(link, b"link")?;
            self.links
                .lock()
                .unwrap()
                .push((link.to_path_buf(), target.to_path_buf()));
            Ok(())
        }

        fn remove_old_anticheat_product(&self, _folder: &Path) -> Result<(), String> {
            *self.eac_calls.lock().unwrap() += 1;
            let mut failing = self.eac_fails.lock().unwrap();
            if *failing > 0 {
                *failing -= 1;
                return Err("declined".to_owned());
            }
            Ok(())
        }

        fn can_write(&self, _folder: &Path) -> bool {
            *self.writable.lock().unwrap()
        }

        fn old_client_running(&self) -> bool {
            *self.old_client.lock().unwrap()
        }

        fn grant_folder_access(&self, game: Game) -> Result<(), String> {
            self.grants.lock().unwrap().push(game);
            if !self.grant_works {
                return Err("declined".to_owned());
            }
            *self.writable.lock().unwrap() = true;
            Ok(())
        }
    }

    #[test]
    fn a_writable_game_folder_needs_no_grant() {
        let (_dir, paths, game) = sandbox();
        let fake = Fake::new(0);
        run(&paths, both(&game), &fake);
        assert!(fake.grants.lock().unwrap().is_empty());
    }

    #[test]
    fn a_game_folder_that_refuses_writes_asks_for_the_grant_once_per_game() {
        let (_dir, paths, game) = sandbox();
        put(&game.join(VERSION_FILE), "1");
        let zero_hour = Folders {
            zero_hour: Some(&game),
            generals: None,
        };
        let fake = Fake::read_only(true);
        run(&paths, zero_hour, &fake);
        assert_eq!(*fake.grants.lock().unwrap(), [Game::ZeroHour]);
        assert!(
            !game.join(VERSION_FILE).exists(),
            "the files go after the grant"
        );

        let fake = Fake::read_only(true);
        run(&paths, both(&game), &fake);
        assert_eq!(
            *fake.grants.lock().unwrap(),
            [Game::Generals],
            "Zero Hour is done, Generals still has its step"
        );
    }

    #[test]
    fn a_declined_grant_is_not_asked_again() {
        let (_dir, paths, game) = sandbox();
        let fake = Fake::read_only(false);
        let folders = Folders {
            zero_hour: Some(&game),
            generals: None,
        };
        run(&paths, folders, &fake);
        run(&paths, folders, &fake);
        assert_eq!(*fake.grants.lock().unwrap(), [Game::ZeroHour]);
    }

    #[test]
    fn the_write_probe_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        assert!(can_write_in(dir.path()));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(!can_write_in(&dir.path().join("missing")));
    }

    fn both(game: &Path) -> Folders<'_> {
        Folders {
            zero_hour: Some(game),
            generals: Some(game),
        }
    }

    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn sandbox() -> (tempfile::TempDir, AppPaths, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        let game = dir.path().join("game");
        fs::create_dir_all(&game).unwrap();
        (dir, paths, game)
    }

    #[test]
    fn the_old_clients_files_go_and_retail_and_own_builds_stay() {
        let (_dir, _paths, game) = sandbox();
        for name in [
            "GeneralsOnline.exe",
            "GeneralsOnlineZH_60.exe",
            "EAC_LaunchGeneralsOnline.exe",
            "abseil_dll.dll",
            "zlib1.dll",
            "patchdata.json",
            VERSION_FILE,
            r"EasyAntiCheat\Settings.json",
            r"plugins\easyanticheat\a.dll",
            r"plugins\goanticheat\b.dll",
            "EasyAntiCheat_EOS_Setup.exe",
        ] {
            put(&game.join(name), "old");
        }
        let kept = [
            "binkw32.dll",
            "genonline_zerohour.exe",
            "d3d8.dll",
            "d3d8.cfg",
            "dbghelp.dll",
            "W3DZH.big",
            r"plugins\genonline_eos\x.dll",
        ];
        for name in kept {
            put(&game.join(name), "mine");
        }
        remove_client_files(&game, true).unwrap();
        for name in [
            "GeneralsOnline.exe",
            "GeneralsOnlineZH_60.exe",
            "EAC_LaunchGeneralsOnline.exe",
            "abseil_dll.dll",
            "zlib1.dll",
            "patchdata.json",
            VERSION_FILE,
            "EasyAntiCheat",
            r"plugins\easyanticheat",
            r"plugins\goanticheat",
            "EasyAntiCheat_EOS_Setup.exe",
        ] {
            assert!(!game.join(name).exists(), "{name} is gone");
        }
        for name in kept {
            assert!(game.join(name).exists(), "{name} stays");
        }
    }

    #[test]
    fn shared_names_stay_without_a_legacy_marker() {
        let (_dir, _paths, game) = sandbox();
        for name in ["zlib1.dll", "libcurl.dll", "GeneralsOnline.exe"] {
            put(&game.join(name), "x");
        }
        remove_client_files(&game, true).unwrap();
        assert!(game.join("zlib1.dll").exists() && game.join("libcurl.dll").exists());
        assert!(!game.join("GeneralsOnline.exe").exists());
    }

    #[test]
    fn the_record_entries_go_then_the_record_itself() {
        let (_dir, _paths, game) = sandbox();
        put(&game.join("Data").join("old.ini"), "x");
        put(&game.join("GeneralsOnlineGameData").join("p.big"), "x");
        put(&game.join("genonline_own.dll"), "x");
        put(&game.join("binkw32.dll"), "x");
        let record = r#"{"files":[
            {"root":"install","path":"Data/old.ini"},
            {"root":"install","path":"GeneralsOnlineGameData/p.big"},
            {"root":"install","path":"genonline_own.dll"},
            {"root":"install","path":"binkw32.dll"},
            {"root":"install","path":"../outside.dll"},
            {"root":"documents","path":"Maps/m.map"}]}"#;
        put(&game.join(inventory::FILE_NAME), record);
        let outside = game.parent().unwrap().join("outside.dll");
        put(&outside, "x");
        remove_client_files(&game, true).unwrap();
        assert!(!game.join("Data").exists());
        assert!(game.join("GeneralsOnlineGameData").join("p.big").exists());
        assert!(game.join("genonline_own.dll").exists() && game.join("binkw32.dll").exists());
        assert!(outside.exists());
        assert!(!game.join(inventory::FILE_NAME).exists());
    }

    #[test]
    fn a_new_clients_anticheat_folder_stays() {
        let (_dir, _paths, game) = sandbox();
        put(&game.join(VERSION_FILE), "1");
        put(
            &game.join("EasyAntiCheat").join("Settings.json"),
            &format!(r#"{{"productid":"{}"}}"#, eac::CLIENT_PRODUCT),
        );
        remove_client_files(&game, true).unwrap();
        assert!(game.join("EasyAntiCheat").join("Settings.json").exists());
        assert!(!game.join(VERSION_FILE).exists());
    }

    #[test]
    fn dxwrapper_goes_from_both_games() {
        let (_dir, paths, game) = sandbox();
        let generals = game.parent().unwrap().join("generals");
        for folder in [&game, &generals] {
            put(&folder.join("dxwrapper_go.dll"), "x");
            put(&folder.join("dxwrapper_go.ini"), "x");
            put(&folder.join("d3d8.dll"), "gentool");
        }
        let fake = Fake::new(0);
        let folders = Folders {
            zero_hour: Some(&game),
            generals: Some(&generals),
        };
        run(&paths, folders, &fake);
        for folder in [&game, &generals] {
            assert!(!folder.join("dxwrapper_go.dll").exists());
            assert!(!folder.join("dxwrapper_go.ini").exists());
            assert!(folder.join("d3d8.dll").exists());
        }
    }

    #[test]
    fn the_data_folders_go_and_maps_and_screenshots_stay() {
        let (_dir, paths, game) = sandbox();
        let data = paths.documents_data().to_path_buf();
        let documents = data.parent().unwrap().to_path_buf();
        for name in DATA_FOLDERS {
            put(&data.join(name).join("f.txt"), "x");
            put(&documents.join(name).join("f.txt"), "x");
        }
        put(&data.join("Maps").join("m.map"), "x");
        put(&data.join("Screenshots").join("s.png"), "x");
        let fake = Fake::new(0);
        run(
            &paths,
            Folders {
                zero_hour: Some(&game),
                generals: None,
            },
            &fake,
        );
        for name in DATA_FOLDERS {
            assert!(!data.join(name).exists() && !documents.join(name).exists());
        }
        assert!(data.join("Maps").join("m.map").exists());
        assert!(data.join("Screenshots").join("s.png").exists());
    }

    const PREFERENCES: [&str; 5] = [
        "QMPref1.ini",
        "CustomPref1.ini",
        "GSMiscPref1.ini",
        "IgnorePref1.ini",
        "Ladders1.ini",
    ];

    #[test]
    fn each_games_preference_files_move_to_its_own_subfolder_without_overwriting() {
        for (game, folder, text) in [
            (Game::ZeroHour, "zerohour", "zh"),
            (Game::Generals, "generals", "gen"),
        ] {
            let (_dir, paths, _game) = sandbox();
            let game_paths = paths.for_game(game);
            let data = game_paths.game_data_dir();
            for name in PREFERENCES {
                put(&data.join(name), text);
            }
            for name in OLD_SETTINGS_FILES {
                put(&data.join(name), "old");
            }
            put(&data.join("Other.ini"), "stays");
            put(
                &game_paths
                    .documents_data()
                    .join("Maps")
                    .join("mapcache.json"),
                text,
            );
            put(
                &game_paths
                    .documents_data()
                    .join("Maps")
                    .join("MapCache.ini"),
                "ini",
            );
            let target = paths.local_root().join(folder);
            put(&target.join("QMPref1.ini"), "kept");
            run_settings(&paths, false);
            let read = |name: &str| fs::read_to_string(target.join(name)).unwrap();
            assert_eq!(read("QMPref1.ini"), "kept");
            for name in &PREFERENCES[1..] {
                assert_eq!(read(name), text);
                assert!(!data.join(name).exists());
            }
            assert_eq!(read("mapcache.json"), text);
            assert!(
                !game_paths
                    .documents_data()
                    .join("Maps")
                    .join("mapcache.json")
                    .exists()
            );
            assert!(
                game_paths
                    .documents_data()
                    .join("Maps")
                    .join("MapCache.ini")
                    .exists()
            );
            // The file that was not moved and an unrelated one keep the folder alive.
            assert!(data.join("QMPref1.ini").exists() && data.join("Other.ini").exists());
            for name in OLD_SETTINGS_FILES {
                assert!(!data.join(name).exists(), "{name} is gone");
            }
        }
    }

    #[test]
    fn an_existing_map_cache_is_kept_and_the_old_one_goes() {
        let (_dir, paths, _game) = sandbox();
        let old = paths.documents_data().join("Maps").join("mapcache.json");
        put(&old, "old");
        put(
            &paths.local_root().join("zerohour").join("mapcache.json"),
            "new",
        );
        run_settings(&paths, false);
        let kept = paths.local_root().join("zerohour").join("mapcache.json");
        assert_eq!(fs::read_to_string(kept).unwrap(), "new");
        assert!(!old.exists());
    }

    #[test]
    fn an_emptied_settings_folder_goes() {
        let (_dir, paths, _game) = sandbox();
        put(&paths.game_data_dir().join("GeneralsOnline.log"), "x");
        run_settings(&paths, false);
        assert!(!paths.game_data_dir().exists());
    }

    #[test]
    fn settings_json_carries_over_where_the_client_file_has_no_value() {
        let (_dir, paths, _game) = sandbox();
        let old = r#"{
            "camera": {"min_height": 150.0, "max_height_only_when_lobby_host": true, "move_speed_ratio": 2.0},
            "chat": {"duration_seconds_until_fade_out": 30},
            "render": {"limit_framerate": true, "fps_limit": 90, "stats_overlay": true},
            "social": {"notification_player_online": false, "notification_other": true, "name": "x"},
            "network": {"http_version": 2, "use_alternative_endpoint": true},
            "debug": {"verbose_logging": true},
            "data_packs": {"use_community_data_patch": false},
            "plugins": {"anticheat": "genonline_eos"}
        }"#;
        put(&paths.game_data_dir().join("settings.json"), old);
        put(
            &paths.client_json(),
            r#"{"schema_version":1,"camera":{"min_height":99},"unknown":{"keep":1}}"#,
        );
        run_settings(&paths, false);
        let new: Value = serde_json::from_slice(&fs::read(paths.client_json()).unwrap()).unwrap();
        assert_eq!(new["camera"]["min_height"], 99);
        assert_eq!(new["camera"]["max_height_only_when_lobby_host"], true);
        assert!(new["camera"].get("move_speed_ratio").is_none());
        assert_eq!(new["chat"]["duration_seconds_until_fade_out"], 30);
        assert_eq!(new["render"]["fps_limit"], 90);
        assert_eq!(new["render"]["limit_framerate"], true);
        assert!(new["render"].get("stats_overlay").is_none());
        assert_eq!(new["social"]["notification_player_online"], false);
        assert_eq!(new["social"]["notification_other"], true);
        assert!(new["social"].get("name").is_none());
        assert!(new.get("network").is_none() && new.get("debug").is_none());
        assert!(
            new.get("data_packs").is_none(),
            "profiles own the patch now"
        );
        assert_eq!(new["unknown"]["keep"], 1);
        assert_eq!(
            client::read_client_anticheat(&paths.client_json()),
            "genonline_eos"
        );
        assert!(!paths.game_data_dir().join("settings.json").exists());
    }

    #[test]
    fn the_observer_keys_of_options_ini_move_into_the_client_file() {
        let (_dir, paths, _game) = sandbox();
        let options = paths.options_ini();
        put(
            &options,
            "; keep\r\nSendDelay = yes\r\nObserverStatsFontSize = 9\r\nObserverNotificationFontSize = 12\r\nObserverNotificationSpecialPowerUsage = no\r\nObserverNotificationSpecialPowerPurchase = yes\r\nObserverNotificationMilestone = no\r\nMusicVolume = 70\r\n",
        );
        put(
            &paths.client_json(),
            r#"{"observer":{"stats_font_size":5}}"#,
        );
        run_settings(&paths, false);
        let new: Value = serde_json::from_slice(&fs::read(paths.client_json()).unwrap()).unwrap();
        assert_eq!(new["observer"]["stats_font_size"], 5);
        assert_eq!(new["observer"]["notification_font_size"], 12);
        assert_eq!(new["observer"]["notification_special_power_usage"], false);
        assert_eq!(new["observer"]["notification_special_power_purchase"], true);
        assert_eq!(new["observer"]["notification_milestone"], false);
        assert_eq!(
            fs::read_to_string(&options).unwrap(),
            "; keep\r\nMusicVolume = 70\r\n"
        );
    }

    #[test]
    fn the_updater_download_no_longer_keeps_the_settings_folder() {
        let (_dir, paths, _game) = sandbox();
        let data = paths.game_data_dir();
        put(&data.join("Update").join("genonline_setup.exe"), "setup");
        run_settings(&paths, false);
        assert!(
            !data.exists(),
            "the updater's download no longer keeps the folder"
        );
        // Both steps ran in that start, so a log written later stays: every step runs once.
        put(&data.join("GeneralsOnline.log"), "later");
        run_settings(&paths, false);
        assert!(data.exists());
    }

    #[test]
    fn an_install_that_finished_the_settings_step_before_clears_its_leftovers() {
        let (_dir, paths, _game) = sandbox();
        let data = paths.game_data_dir();
        put(
            &paths.cleanup_record(),
            r#"{"done":{"zero_hour":["preferences","settings","options_ini"]}}"#,
        );
        put(&data.join("GeneralsOnline.log"), "log");
        put(&data.join("Update").join("genonline_setup.exe"), "setup");
        run_settings(&paths, false);
        assert!(!data.exists());
    }

    #[test]
    fn nothing_is_cleaned_while_the_old_client_runs() {
        let (_dir, paths, game) = sandbox();
        put(&game.join("GeneralsOnline.exe"), "old launcher");
        let fake = Fake::new(0);
        *fake.old_client.lock().unwrap() = true;
        run(
            &paths,
            Folders {
                zero_hour: Some(&game),
                generals: None,
            },
            &fake,
        );
        assert!(game.join("GeneralsOnline.exe").exists());
        assert!(
            !crate::platform::state_file::exists(&paths.cleanup_record()),
            "no step is recorded"
        );
        for (name, old) in [
            ("GeneralsOnlineZH_60", true),
            ("GeneralsOnlineZH", true),
            ("GeneralsOnline", true),
            ("EAC_LaunchGeneralsOnline", true),
            ("genonline_zerohour", false),
            ("generals", false),
        ] {
            assert_eq!(is_old_client_process(name), old, "{name}");
        }
    }

    #[test]
    fn the_settings_step_does_not_run_while_the_game_runs() {
        let (_dir, paths, _game) = sandbox();
        put(&paths.game_data_dir().join("settings.json"), "{}");
        run_settings(&paths, true);
        assert!(paths.game_data_dir().join("settings.json").exists());
    }

    #[test]
    fn screenshots_move_without_overwriting() {
        let (_dir, paths, game) = sandbox();
        let data = paths.documents_data().to_path_buf();
        put(&data.join(SCREENSHOTS_OLD).join("a.png"), "old a");
        put(&data.join(SCREENSHOTS_OLD).join("b.png"), "old b");
        put(&data.join(SCREENSHOTS).join("a.png"), "kept a");
        let fake = Fake::new(0);
        run(
            &paths,
            Folders {
                zero_hour: Some(&game),
                generals: None,
            },
            &fake,
        );
        let read = |name: &str| fs::read_to_string(data.join(SCREENSHOTS).join(name)).unwrap();
        assert_eq!(read("a.png"), "kept a");
        assert_eq!(read("a (2).png"), "old a");
        assert_eq!(read("b.png"), "old b");
        assert!(!data.join(SCREENSHOTS_OLD).exists());
    }

    #[test]
    fn the_genonline_link_points_at_the_client_folder_in_each_data_folder() {
        let (_dir, paths, game) = sandbox();
        let generals_data = paths
            .for_game(Game::Generals)
            .documents_data()
            .to_path_buf();
        let generals = game.parent().unwrap().join("generals");
        let fake = Fake::new(0);
        let folders = Folders {
            zero_hour: Some(&game),
            generals: Some(&generals),
        };
        // The Generals data folder does not exist yet, so only Zero Hour gets a link.
        run(&paths, folders, &fake);
        assert_eq!(fake.links.lock().unwrap().len(), 1);
        let (link, target) = fake.links.lock().unwrap()[0].clone();
        assert_eq!(link, paths.documents_data().join(LINK_NAME));
        assert_eq!(target, paths.local_root());
        assert!(!generals_data.join(LINK_NAME).exists());
    }

    #[test]
    fn the_generals_data_folder_gets_its_link_when_it_exists() {
        let (_dir, paths, game) = sandbox();
        let generals_data = paths
            .for_game(Game::Generals)
            .documents_data()
            .to_path_buf();
        fs::create_dir_all(&generals_data).unwrap();
        let generals = game.parent().unwrap().join("generals");
        let fake = Fake::new(0);
        let folders = Folders {
            zero_hour: Some(&game),
            generals: Some(&generals),
        };
        run(&paths, folders, &fake);
        assert!(generals_data.join(LINK_NAME).exists());
        assert_eq!(fake.links.lock().unwrap().len(), 2);
    }

    #[test]
    fn the_cleanup_runs_once_and_a_failed_step_is_retried() {
        let (_dir, paths, game) = sandbox();
        put(&game.join(VERSION_FILE), "1");
        put(&game.join(EAC_SETUP), "setup");
        put(&game.join("zlib1.dll"), "x");
        // The first uninstall is declined.
        let fake = Fake::new(1);
        let folders = Folders {
            zero_hour: Some(&game),
            generals: None,
        };
        run(&paths, folders, &fake);
        assert_eq!(*fake.eac_calls.lock().unwrap(), 1);
        // The setup stays for the retry, and so does the marker.
        assert!(game.join(EAC_SETUP).exists() && game.join(VERSION_FILE).exists());
        assert!(!game.join("zlib1.dll").exists());
        run(&paths, folders, &fake);
        assert_eq!(*fake.eac_calls.lock().unwrap(), 2);
        assert!(!game.join(EAC_SETUP).exists() && !game.join(VERSION_FILE).exists());
        // Everything is recorded now, so nothing runs again.
        put(&game.join("dxwrapper_go.dll"), "again");
        run(&paths, folders, &fake);
        assert_eq!(*fake.eac_calls.lock().unwrap(), 2);
        assert!(game.join("dxwrapper_go.dll").exists());
        let record = Record::load(&paths.cleanup_record());
        for step in [
            Step::EasyAntiCheat,
            Step::Files,
            Step::Dxwrapper,
            Step::Data,
            Step::Screenshots,
            Step::Link,
        ] {
            assert!(record.is_done(Game::ZeroHour, step), "{}", step.name());
        }
    }
}
