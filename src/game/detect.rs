//! Game detection and the setup-time directory validation.
//!
//! Candidate order, first one containing the validation file wins:
//! app folder, saved install path, EA registry keys (32-bit view then 64-bit view), current
//! directory, then Steam libraries. All machine access goes through [`Sources`].
//!
//! Generals (the original game) is found the same way from its own records
//! ([`find_generals_candidates`]): the `EA Games\Generals` key, The First Decade's `gr_folder`,
//! the folder beside Origin's or the EA app's Zero Hour, the sibling of a registered Zero Hour and
//! the Steam libraries. A folder counts as Generals when it is Generals data
//! ([`check_generals_data`]). Steam's [`ZERO_HOUR_GENERALS_FOLDER`] inside Zero Hour comes last.

use crate::{
    game::paths::InstallPathStore,
    platform::{
        fsutil,
        profile::{self, Profile},
        registry::{self, Hive, View},
    },
};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};

const EA_ROOT: &str = r"SOFTWARE\Electronic Arts\EA Games";
const EA_GAMES_ROOT: &str = r"SOFTWARE\EA Games";
const STEAM_USER_KEY: &str = r"Software\Valve\Steam";
const STEAM_MACHINE_KEY: &str = r"SOFTWARE\Valve\Steam";

/// The original game's INI archive, which Zero Hour does not ship, so its presence marks a Generals folder.
pub const GENERALS_VALIDATION_FILE: &str = "INI.big";
/// The archives a folder must hold to count as Generals data. Only their presence is checked.
pub const GENERALS_DATA_FILES: [&str; 5] = [
    GENERALS_VALIDATION_FILE,
    "Textures.big",
    "W3D.big",
    "Terrain.big",
    "Maps.big",
];
/// Zero Hour's own archives, which a Generals data folder never holds.
const ZERO_HOUR_ARCHIVES: [&str; 2] = ["INIZH.big", "W3DZH.big"];
/// Steam's Zero Hour keeps Generals' archives in this subfolder, without Generals' exe, Miles or Bink.
pub const ZERO_HOUR_GENERALS_FOLDER: &str = "ZH_Generals";
const ZERO_HOUR_SETUP_FILES: [&str; 2] = ["Generals.exe", "W3DZH.big"];
const GENERALS_FOLDERS: [&str; 2] = ["Command and Conquer Generals", "Command & Conquer Generals"];
/// Steam's app IDs of the two games. Their `appmanifest_<id>.acf` names the folder in `installdir`, under the `common` folder of `steamapps`.
pub const STEAM_ZERO_HOUR_APP: &str = "2732960";
const STEAM_GENERALS_APP: &str = "2229870";
/// The Start menu shortcuts that only the retail disc installer creates, as GenPatcher checks them.
/// They are the evidence for "Retail disc" in English, German, French and Korean editions.
/// Each pair is the folder below `Programs`, then the shortcut.
const RETAIL_DISC_SHORTCUTS: [(&str, &str); 6] = [
    (
        r"EA Games\Command & Conquer Generals",
        "Electronic Registration.lnk",
    ),
    (
        r"EA Games\Command & Conquer Generals",
        "Technischer Kundendienst.lnk",
    ),
    (
        r"EA Games\Command & Conquer(TM) Generäle",
        "Technischer Kundendienst.lnk",
    ),
    (
        r"EA Games\Command & Conquer(TM) Generäle",
        "Electronic Registration.lnk",
    ),
    (
        r"EA Games\Command & Conquer Generals",
        "Inscription électronique.lnk",
    ),
    (r"EA Games\Command & Conquer Generals", "전자 등록.lnk"),
];

/// The game selected in the launcher's rail, which `launcher-ui.json` keeps.
/// A file from before the rail has none and opens on Zero Hour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Game {
    #[default]
    ZeroHour,
    Generals,
}

/// Where a candidate directory came from, as far as the records tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    AppFolder,
    Saved,
    /// A plain `InstallPath` under the EA keys with no evidence of who wrote it.
    /// It may be the retail disc installer, a repack, or a store install whose own records were not found.
    EaRegistry,
    /// An [`Origin::EaRegistry`] folder on a machine where the retail disc installer's Start menu
    /// shortcuts exist ([`RETAIL_DISC_SHORTCUTS`]).
    RetailDisc,
    /// Origin or the EA app, from the `Install Dir` value under `EA Games`. Telling the two apart needs Origin's own
    /// records, which are not read.
    EaApp,
    /// The First Decade collection (`zh_folder`, `gr_folder`).
    FirstDecade,
    CurrentFolder,
    Steam,
}

impl Origin {
    /// A store or collection that installed the folder itself (its records name it).
    pub fn is_store(self) -> bool {
        matches!(self, Origin::Steam | Origin::EaApp | Origin::FirstDecade)
    }
}

/// Why a folder is not Generals data ([`check_generals_data`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneralsProblem {
    /// One of [`GENERALS_DATA_FILES`] is not there.
    Missing(&'static str),
    /// The folder holds Zero Hour's archives, so it is Zero Hour or both games merged.
    ZeroHourFiles,
    /// The folder is the Zero Hour folder or holds it.
    HoldsZeroHour,
}

/// Whether `folder` is Generals data: every one of [`GENERALS_DATA_FILES`] is present, no Zero
/// Hour archive is, and it neither is nor holds `zero_hour` (the Zero Hour folder, when known).
pub fn check_generals_data(folder: &Path, zero_hour: Option<&Path>) -> Result<(), GeneralsProblem> {
    if ZERO_HOUR_ARCHIVES
        .iter()
        .any(|name| fsutil::join_nocase(folder, name).exists())
    {
        return Err(GeneralsProblem::ZeroHourFiles);
    }
    if zero_hour.is_some_and(|zero_hour| holds(folder, zero_hour)) {
        return Err(GeneralsProblem::HoldsZeroHour);
    }
    match GENERALS_DATA_FILES
        .iter()
        .find(|name| !fsutil::join_nocase(folder, name).is_file())
    {
        Some(name) => Err(GeneralsProblem::Missing(name)),
        None => Ok(()),
    }
}

/// Whether `outer` is `inner` or one of its parents, ignoring case.
fn holds(outer: &Path, inner: &Path) -> bool {
    let lower = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    !outer.as_os_str().is_empty() && lower(inner).starts_with(lower(outer))
}

/// The Generals data Zero Hour loads: the Zero Hour folder's [`ZERO_HOUR_GENERALS_FOLDER`] when it
/// is Generals data, else `generals` when that is.
pub fn zero_hour_generals_data(zero_hour: &Path, generals: &Path) -> Option<PathBuf> {
    let inside = zero_hour.join(ZERO_HOUR_GENERALS_FOLDER);
    if !zero_hour.as_os_str().is_empty() && check_generals_data(&inside, None).is_ok() {
        return Some(inside);
    }
    (!generals.as_os_str().is_empty() && check_generals_data(generals, Some(zero_hour)).is_ok())
        .then(|| generals.to_path_buf())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub path: PathBuf,
    pub origin: Origin,
    pub game: Game,
}

/// Everything detection reads from the machine, so tests can supply a fake.
pub trait Sources {
    fn base_dir(&self) -> Option<PathBuf>;
    fn current_dir(&self) -> Option<PathBuf>;
    /// The persisted install path (`HKCU\Software\GeneralsOnline\InstallPath` or its override).
    fn saved_install_path(&self) -> Option<String>;
    fn registry_string(&self, hive: Hive, view: View, key: &str, value: &str) -> Option<String>;
    /// `%ProgramFiles(x86)%`.
    fn program_files_x86(&self) -> Option<PathBuf>;
    /// Steam's own folders, on a system whose registry does not name them.
    fn steam_client_folders(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    /// The Start menu `Programs` folders, read only to label a folder and never as a folder source.
    fn start_menu_programs(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}

/// The real machine, with the saved install path supplied by the active [`InstallPathStore`].
pub struct SystemSources<'a> {
    pub store: &'a dyn InstallPathStore,
}

impl Sources for SystemSources<'_> {
    fn base_dir(&self) -> Option<PathBuf> {
        std::env::current_exe()
            .ok()?
            .parent()
            .map(Path::to_path_buf)
    }

    fn current_dir(&self) -> Option<PathBuf> {
        std::env::current_dir().ok()
    }

    fn saved_install_path(&self) -> Option<String> {
        self.store.get()
    }

    fn registry_string(&self, hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
        registry::read_string(hive, view, key, value)
    }

    fn program_files_x86(&self) -> Option<PathBuf> {
        crate::game::paths::program_files_x86()
    }

    /// Resolves links, so `~/.steam/root` and the folder behind it count once, and drops the
    /// folders that are not there.
    fn steam_client_folders(&self) -> Vec<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let Some(home) = home.filter(|home| home.is_absolute()) else {
            return Vec::new();
        };
        profile::Active::STEAM_CLIENT_FOLDERS
            .iter()
            .filter_map(|folder| fs::canonicalize(home.join(folder)).ok())
            .collect()
    }

    fn start_menu_programs(&self) -> Vec<PathBuf> {
        let folders = crate::platform::shortcut::Folders::system();
        [folders.programs, folders.common_programs]
            .into_iter()
            .flatten()
            .collect()
    }
}

pub fn normalize_directory(path: &str) -> Option<PathBuf> {
    let trimmed = path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let full = std::path::absolute(trimmed).ok()?;
    let directory = if full.is_file() {
        full.parent()?.to_path_buf()
    } else if full.is_dir() {
        full
    } else {
        return None;
    };
    Some(strip_trailing_separators(directory))
}

fn strip_trailing_separators(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().into_owned();
    let trimmed = text.trim_end_matches(['\\', '/']);
    // Keep drive roots such as `C:\`.
    if trimmed.len() < text.len() && trimmed.ends_with(':') {
        return path;
    }
    if trimmed.is_empty() {
        path
    } else {
        PathBuf::from(trimmed)
    }
}

/// `"path" "<x>"` entries of `libraryfolders.vdf`, with `\\` un-escaped to `\`.
pub fn parse_library_paths(contents: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let regex = R.get_or_init(|| {
        RegexBuilder::new(r#""path"\s+"(?P<path>[^"]+)""#)
            .case_insensitive(true)
            .build()
            .expect("static regex")
    });
    regex
        .captures_iter(contents)
        .map(|caps| caps["path"].replace("\\\\", "\\"))
        .collect()
}

fn push_registry(
    out: &mut Vec<String>,
    sources: &dyn Sources,
    hive: Hive,
    view: View,
    key: &str,
    names: &[&str],
) {
    for name in names {
        if let Some(value) = sources.registry_string(hive, view, key, name)
            && !value.trim().is_empty()
        {
            out.push(value);
        }
    }
}

fn registry_values(sources: &dyn Sources, view: View, key: &str, names: &[&str]) -> Vec<String> {
    let mut values = Vec::new();
    push_registry(&mut values, sources, Hive::LocalMachine, view, key, names);
    values
}

fn join_str(base: &str, child: &str) -> String {
    Path::new(base).join(child).to_string_lossy().into_owned()
}

fn zero_hour_siblings(generals_path: &str) -> Vec<String> {
    let Some(normalized) = normalize_directory(generals_path) else {
        return Vec::new();
    };
    let Some(parent) = normalized.parent() else {
        return Vec::new();
    };
    let mut siblings = vec![
        parent
            .join("Command and Conquer Generals Zero Hour")
            .to_string_lossy()
            .into_owned(),
        parent
            .join("Command & Conquer Generals - Zero Hour")
            .to_string_lossy()
            .into_owned(),
    ];
    // The EA app names Zero Hour after the Generals folder: "<Generals folder> Zero Hour".
    if let Some(name) = normalized.file_name() {
        siblings.push(
            parent
                .join(format!("{} Zero Hour", name.to_string_lossy()))
                .to_string_lossy()
                .into_owned(),
        );
    }
    siblings
}

fn steam_install_dir(library: &Path, app: &str) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let regex = R.get_or_init(|| {
        RegexBuilder::new(r#""installdir"\s+"(?P<dir>[^"]+)""#)
            .case_insensitive(true)
            .build()
            .expect("static regex")
    });
    let manifest = steam_apps(library).join(format!("appmanifest_{app}.acf"));
    let text = String::from_utf8_lossy(&fs::read(manifest).ok()?).into_owned();
    let dir = regex.captures(&text)?["dir"].replace("\\\\", "\\");
    // A plain folder name only: never a path out of `common`.
    (!dir.is_empty() && !dir.contains(['\\', '/', ':']) && dir != ".." && dir != ".").then_some(dir)
}

fn steam_game_folders(library: &Path, configured: &str, app: &str) -> Vec<PathBuf> {
    let common = steam_apps(library).join("common");
    let mut folders = vec![common.join(configured)];
    if let Some(dir) = steam_install_dir(library, app)
        && dir != configured
    {
        folders.push(common.join(dir));
    }
    folders
}

/// An EA-key folder inside a Steam library is Steam's, because Steam writes that key too.
/// Otherwise it is the retail disc's only when the disc installer's Start menu shortcuts exist.
/// The candidate order is kept.
fn label_ea_folders(sources: &dyn Sources, found: &mut [Candidate]) {
    let mut retail: Option<bool> = None;
    for candidate in found.iter_mut().filter(|c| c.origin == Origin::EaRegistry) {
        if in_steam_library(&candidate.path) {
            candidate.origin = Origin::Steam;
        } else if *retail.get_or_insert_with(|| has_retail_disc_shortcuts(sources)) {
            candidate.origin = Origin::RetailDisc;
        }
    }
}

fn in_steam_library(path: &Path) -> bool {
    path.components().any(|part| {
        part.as_os_str()
            .to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case("steamapps"))
    })
}

fn has_retail_disc_shortcuts(sources: &dyn Sources) -> bool {
    sources.start_menu_programs().iter().any(|programs| {
        RETAIL_DISC_SHORTCUTS
            .iter()
            .any(|(folder, link)| programs.join(folder).join(link).is_file())
    })
}

fn game_registry_candidates(sources: &dyn Sources) -> Vec<(String, Origin)> {
    let mut out = Vec::new();
    for view in [View::Registry32, View::Registry64] {
        let ea_zh = format!(r"{EA_ROOT}\Command and Conquer Generals Zero Hour");
        let zero_hour = format!(r"{EA_ROOT}\ZeroHour");
        let first_decade = format!(r"{EA_ROOT}\Command and Conquer The First Decade");
        let origin_key = format!(r"{EA_GAMES_ROOT}\Command and Conquer Generals Zero Hour");
        let generals = format!(r"{EA_ROOT}\Generals");

        for value in registry_values(sources, view, &ea_zh, &["InstallPath", "installpath"]) {
            out.push((value, Origin::EaRegistry));
        }
        // Only the Steam release writes `EA GamesZeroHour` (GenDozer's rule).
        for value in registry_values(sources, view, &zero_hour, &["InstallPath", "installpath"]) {
            out.push((value, Origin::Steam));
        }
        for value in registry_values(sources, view, &first_decade, &["zh_folder"]) {
            out.push((value, Origin::FirstDecade));
        }
        for root in registry_values(sources, view, &origin_key, &["Install Dir"]) {
            let nested = join_str(&root, "Command and Conquer Generals Zero Hour");
            out.push((root, Origin::EaApp));
            out.push((nested, Origin::EaApp));
        }
        for root in registry_values(sources, view, &generals, &["InstallPath", "installpath"]) {
            for sibling in zero_hour_siblings(&root) {
                out.push((sibling, Origin::EaRegistry));
            }
        }
    }
    out
}

fn steam_roots(sources: &dyn Sources) -> Vec<PathBuf> {
    let mut raw = Vec::new();
    push_registry(
        &mut raw,
        sources,
        Hive::CurrentUser,
        View::Default,
        STEAM_USER_KEY,
        &["SteamPath", "InstallPath"],
    );
    // The 32-bit view comes first, because Steam registers its `WOW6432Node` key there.
    // Views are selected by name, not by path, because the default view of the 32-bit launcher is the redirected one.
    for view in [View::Registry32, View::Registry64] {
        push_registry(
            &mut raw,
            sources,
            Hive::LocalMachine,
            view,
            STEAM_MACHINE_KEY,
            &["InstallPath"],
        );
    }
    if let Some(program_files) = sources.program_files_x86() {
        raw.push(program_files.join("Steam").to_string_lossy().into_owned());
    }
    raw.extend(
        sources
            .steam_client_folders()
            .iter()
            .map(|folder| folder.to_string_lossy().into_owned()),
    );
    let mut roots: Vec<PathBuf> = Vec::new();
    for value in raw {
        if let Some(root) = normalize_directory(&value)
            && !roots.iter().any(|r| same_path(r, &root))
        {
            roots.push(root);
        }
    }
    roots
}

/// The `steamapps` folder of `library`. Where case matters, Steam also accepts it spelled otherwise,
/// as older installs do with `SteamApps`.
fn steam_apps(library: &Path) -> PathBuf {
    fsutil::join_nocase(library, "steamapps")
}

fn steam_library_roots(steam_root: &Path) -> Vec<PathBuf> {
    let mut roots = vec![steam_root.to_path_buf()];
    let vdf = steam_apps(steam_root).join("libraryfolders.vdf");
    if let Ok(contents) = fs::read(&vdf) {
        let text = String::from_utf8_lossy(&contents);
        for path in parse_library_paths(&text) {
            if let Some(normalized) = normalize_directory(&path) {
                roots.push(normalized);
            }
        }
    }
    roots
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

pub fn find_candidates(
    sources: &dyn Sources,
    required: &str,
    steam_game_directory: &str,
) -> Vec<Candidate> {
    let mut raw: Vec<(String, Origin)> = Vec::new();
    if let Some(base) = sources.base_dir() {
        raw.push((base.to_string_lossy().into_owned(), Origin::AppFolder));
    }
    if let Some(saved) = sources.saved_install_path()
        && !saved.trim().is_empty()
    {
        raw.push((saved, Origin::Saved));
    }
    raw.extend(game_registry_candidates(sources));
    if let Some(current) = sources.current_dir() {
        raw.push((
            current.to_string_lossy().into_owned(),
            Origin::CurrentFolder,
        ));
    }
    for root in steam_roots(sources) {
        for library in steam_library_roots(&root) {
            for path in steam_game_folders(&library, steam_game_directory, STEAM_ZERO_HOUR_APP) {
                raw.push((path.to_string_lossy().into_owned(), Origin::Steam));
            }
        }
    }

    let mut found = collect(
        raw,
        &|folder| has_game_installation(folder, required),
        Game::ZeroHour,
    );
    label_ea_folders(sources, &mut found);
    found
}

/// A folder is Generals data by [`check_generals_data`], from any source.
fn generals_data(folder: &Path) -> bool {
    check_generals_data(folder, None).is_ok()
}

fn collect(
    raw: Vec<(String, Origin)>,
    usable: &dyn Fn(&Path) -> bool,
    game: Game,
) -> Vec<Candidate> {
    let mut seen_raw: Vec<String> = Vec::new();
    let mut found: Vec<Candidate> = Vec::new();
    for (value, origin) in raw {
        let key = value.to_lowercase();
        if seen_raw.contains(&key) {
            continue;
        }
        let Some(directory) = normalize_directory(&value) else {
            continue;
        };
        // Only a path that exists counts as seen: where case matters, another spelling of a
        // missing one may be the real folder.
        seen_raw.push(key);
        if !usable(&directory) {
            continue;
        }
        match found.iter_mut().find(|c| same_path(&c.path, &directory)) {
            // Steam, the EA app and The First Decade also write the plain EA key, so a folder that a store names is not a retail disc.
            // The folder keeps its place in the order.
            Some(existing) if existing.origin == Origin::EaRegistry && origin.is_store() => {
                existing.origin = origin;
            }
            Some(_) => {}
            None => found.push(Candidate {
                path: directory,
                origin,
                game,
            }),
        }
    }
    found
}

/// The candidates come from the most specific record first, and a folder counts when it is
/// Generals data ([`check_generals_data`]). The real Generals folders come first, and the
/// [`ZERO_HOUR_GENERALS_FOLDER`] of a Zero Hour folder only last.
/// The launcher's own folder, the current folder and the saved install path are Zero Hour records and are not used.
pub fn find_generals_candidates(
    sources: &dyn Sources,
    steam_zero_hour_directory: &str,
) -> Vec<Candidate> {
    let mut raw = generals_registry_raw(sources);
    let mut inside_zero_hour = Vec::new();
    for root in steam_roots(sources) {
        for library in steam_library_roots(&root) {
            for zero_hour in
                steam_game_folders(&library, steam_zero_hour_directory, STEAM_ZERO_HOUR_APP)
            {
                inside_zero_hour.push((
                    zero_hour
                        .join(ZERO_HOUR_GENERALS_FOLDER)
                        .to_string_lossy()
                        .into_owned(),
                    Origin::Steam,
                ));
            }
            let common = steam_apps(&library).join("common");
            for name in GENERALS_FOLDERS {
                for path in [
                    common.join(name),
                    common.join(steam_zero_hour_directory).join(name),
                ] {
                    raw.push((path.to_string_lossy().into_owned(), Origin::Steam));
                }
            }
            if let Some(dir) = steam_install_dir(&library, STEAM_GENERALS_APP) {
                raw.push((
                    common.join(dir).to_string_lossy().into_owned(),
                    Origin::Steam,
                ));
            }
        }
    }
    for (zero_hour, origin) in game_registry_candidates(sources) {
        if let Some(directory) = normalize_directory(&zero_hour) {
            inside_zero_hour.push((
                directory
                    .join(ZERO_HOUR_GENERALS_FOLDER)
                    .to_string_lossy()
                    .into_owned(),
                origin,
            ));
        }
    }
    raw.extend(inside_zero_hour);
    let mut found = collect(raw, &generals_data, Game::Generals);
    label_ea_folders(sources, &mut found);
    found
}

fn generals_registry_raw(sources: &dyn Sources) -> Vec<(String, Origin)> {
    let mut raw: Vec<(String, Origin)> = Vec::new();
    for view in [View::Registry32, View::Registry64] {
        let generals = format!(r"{EA_ROOT}\Generals");
        let first_decade = format!(r"{EA_ROOT}\Command and Conquer The First Decade");
        let origin_key = format!(r"{EA_GAMES_ROOT}\Command and Conquer Generals Zero Hour");
        for value in registry_values(sources, view, &generals, &["InstallPath", "installpath"]) {
            raw.push((value, Origin::EaRegistry));
        }
        for value in registry_values(sources, view, &first_decade, &["gr_folder"]) {
            raw.push((value, Origin::FirstDecade));
        }
        for root in registry_values(sources, view, &origin_key, &["Install Dir"]) {
            for name in GENERALS_FOLDERS {
                raw.push((join_str(&root, name), Origin::EaApp));
            }
        }
    }
    // Beside a Zero Hour folder the registry names (the games install side by side).
    for (zero_hour, origin) in game_registry_candidates(sources) {
        let Some(parent) = normalize_directory(&zero_hour)
            .and_then(|directory| directory.parent().map(Path::to_path_buf))
        else {
            continue;
        };
        for name in GENERALS_FOLDERS {
            raw.push((parent.join(name).to_string_lossy().into_owned(), origin));
        }
    }
    raw
}

/// The archive that recognises a Zero Hour folder when only the archives count, per the folder-access rules.
pub const ZERO_HOUR_VALIDATION_FILE: &str = "W3DZH.big";

/// Each archive must be a plain, non-empty file, not a link.
pub fn game_of_folder(directory: &Path) -> Option<Game> {
    if has_plain_file(directory, ZERO_HOUR_VALIDATION_FILE) {
        Some(Game::ZeroHour)
    } else if has_plain_file(directory, GENERALS_VALIDATION_FILE) {
        Some(Game::Generals)
    } else {
        None
    }
}

/// Only the `HKLM` records count, because only an administrator can write them.
/// Never `HKCU`, Steam's user records, the saved install path, the launcher's folder or the current folder.
/// The elevated helper takes the folders it opens for the `Users` group only from here.
/// Setup previews the same list without elevation.
pub fn machine_game_folders(sources: &dyn Sources) -> Vec<Candidate> {
    let machine = MachineOnly(sources);
    let mut found = collect(
        game_registry_candidates(&machine),
        &|folder| has_game_installation(folder, ZERO_HOUR_VALIDATION_FILE),
        Game::ZeroHour,
    );
    found.extend(collect(
        generals_registry_raw(&machine),
        &generals_data,
        Game::Generals,
    ));
    found
}

struct MachineOnly<'a>(&'a dyn Sources);

impl Sources for MachineOnly<'_> {
    fn base_dir(&self) -> Option<PathBuf> {
        None
    }
    fn current_dir(&self) -> Option<PathBuf> {
        None
    }
    fn saved_install_path(&self) -> Option<String> {
        None
    }
    fn registry_string(&self, hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
        (hive == Hive::LocalMachine)
            .then(|| self.0.registry_string(hive, view, key, value))
            .flatten()
    }
    fn program_files_x86(&self) -> Option<PathBuf> {
        None
    }
}

/// The `Sources` that the elevated helper reads, holding only the machine's install records.
pub struct MachineRecords;

impl Sources for MachineRecords {
    fn base_dir(&self) -> Option<PathBuf> {
        None
    }
    fn current_dir(&self) -> Option<PathBuf> {
        None
    }
    fn saved_install_path(&self) -> Option<String> {
        None
    }
    fn registry_string(&self, hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
        (hive == Hive::LocalMachine)
            .then(|| registry::read_string(hive, view, key, value))
            .flatten()
    }
    fn program_files_x86(&self) -> Option<PathBuf> {
        None
    }
}

/// The first candidate, or else the app folder, so that the UI can show "Locate Zero Hour" when it lacks the validation file.
pub fn find(sources: &dyn Sources, required: &str, steam_game_directory: &str) -> PathBuf {
    find_candidates(sources, required, steam_game_directory)
        .into_iter()
        .next()
        .map(|c| c.path)
        .or_else(|| sources.base_dir())
        .unwrap_or_default()
}

pub fn has_game_installation(directory: &Path, required: &str) -> bool {
    fsutil::join_nocase(directory, required).is_file()
}

pub fn persist_if_valid(
    store: &dyn InstallPathStore,
    directory: &Path,
    required: &str,
) -> std::io::Result<bool> {
    let Ok(full) = std::path::absolute(directory) else {
        return Ok(false);
    };
    if !has_game_installation(&full, required) {
        return Ok(false);
    }
    store.set(&full.to_string_lossy())?;
    Ok(true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryError {
    Required,
    NotLocalAbsolute,
    DriveRoot,
    ReparsePoint,
    MissingGameFiles,
    /// A Generals folder that is not Generals data, and why.
    NotGenerals(GeneralsProblem),
}

/// A full path on a local drive as this platform writes it ([`fsutil::is_local_absolute`]), with
/// no other separator and no control characters. It has no `.` or `..` segment, and no name with
/// one of `*?"<>|:` or that ends in a space or a dot.
pub fn is_local_absolute_directory(value: &str) -> bool {
    let path = Path::new(value);
    fsutil::is_local_absolute(path)
        && !value.contains(|c: char| c.is_control() || fsutil::is_foreign_separator(c))
        && !value
            .split(std::path::is_separator)
            .any(|segment| segment == "." || segment == "..")
        && path.components().all(|component| match component {
            Component::Normal(name) => is_plain_name(&name.to_string_lossy()),
            _ => true,
        })
}

fn is_plain_name(name: &str) -> bool {
    !name.contains(['*', '?', '"', '<', '>', '|', ':']) && !name.ends_with([' ', '.'])
}

/// Returns the full path without a trailing separator.
/// No file's contents are read.
pub fn validate_setup_directory(value: &str) -> Result<PathBuf, DirectoryError> {
    validate_directory(value, &ZERO_HOUR_SETUP_FILES)
}

/// A Generals folder is Generals data ([`check_generals_data`]), with or without `generals.exe`,
/// so Steam's [`ZERO_HOUR_GENERALS_FOLDER`] counts too.
pub fn validate_generals_directory(value: &str) -> Result<PathBuf, DirectoryError> {
    let full = validate_directory(value, &[])?;
    check_generals_data(&full, None).map_err(DirectoryError::NotGenerals)?;
    validate_directory(value, &[GENERALS_VALIDATION_FILE])
}

/// The Zero Hour folder around `folder` when `folder` is its [`ZERO_HOUR_GENERALS_FOLDER`].
pub fn zero_hour_of_generals(folder: &Path) -> Option<&Path> {
    let name = folder.file_name()?.to_str()?;
    let parent = folder.parent()?;
    (name.eq_ignore_ascii_case(ZERO_HOUR_GENERALS_FOLDER)
        && game_of_folder(parent) == Some(Game::ZeroHour))
    .then_some(parent)
}

pub fn validate_game_directory(game: Game, value: &str) -> Result<PathBuf, DirectoryError> {
    match game {
        Game::ZeroHour => validate_setup_directory(value),
        Game::Generals => validate_generals_directory(value),
    }
}

/// `value` as an absolute folder without a trailing separator, its links left in place.
pub fn entered_directory(value: &str) -> Option<PathBuf> {
    if !is_local_absolute_directory(value) {
        return None;
    }
    let full = std::path::absolute(value).ok()?;
    Some(full.components().collect())
}

/// The launcher keeps the link path to resolve it again before each launch.
pub fn entered_link(value: &str) -> Option<PathBuf> {
    entered_directory(value).filter(|full| fsutil::has_reparse_ancestor(full).unwrap_or(false))
}

/// The real folder behind `full`, as a plain drive path that passes through no link.
fn real_directory(full: &Path) -> Result<PathBuf, DirectoryError> {
    let real = dunce::canonicalize(full).map_err(|_| DirectoryError::MissingGameFiles)?;
    if !is_local_absolute_directory(&real.to_string_lossy()) {
        return Err(DirectoryError::ReparsePoint);
    }
    match fsutil::has_reparse_ancestor(&real) {
        Ok(false) => Ok(real),
        _ => Err(DirectoryError::ReparsePoint),
    }
}

/// `name` in `folder`, spelled in any case, is a plain, non-empty file, not a link.
fn has_plain_file(folder: &Path, name: &str) -> bool {
    let path = fsutil::join_nocase(folder, name);
    fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0)
        && !fsutil::is_reparse_point(&path).unwrap_or(true)
}

fn validate_directory(value: &str, files: &[&str]) -> Result<PathBuf, DirectoryError> {
    if value.trim().is_empty() {
        return Err(DirectoryError::Required);
    }
    let full = entered_directory(value).ok_or(DirectoryError::NotLocalAbsolute)?;
    if fsutil::is_drive_root(&full) {
        return Err(DirectoryError::DriveRoot);
    }
    let full = match fsutil::has_reparse_ancestor(&full) {
        Ok(false) => full,
        Ok(true) => real_directory(&full)?,
        Err(_) => return Err(DirectoryError::MissingGameFiles),
    };
    if fsutil::is_drive_root(&full) {
        return Err(DirectoryError::DriveRoot);
    }
    if !files.iter().all(|file| has_plain_file(&full, file)) {
        return Err(DirectoryError::MissingGameFiles);
    }
    Ok(full)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{drive_root, on_drive_root};
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake {
        base: Option<PathBuf>,
        cwd: Option<PathBuf>,
        saved: Option<String>,
        program_files: Option<PathBuf>,
        steam_folders: Vec<PathBuf>,
        registry: HashMap<(Hive, View, String, String), String>,
        start_menu: Vec<PathBuf>,
    }

    impl Fake {
        fn reg(&mut self, hive: Hive, view: View, key: &str, value: &str, data: &str) {
            self.registry.insert(
                (hive, view, key.to_lowercase(), value.to_lowercase()),
                data.to_owned(),
            );
        }
    }

    impl Sources for Fake {
        fn base_dir(&self) -> Option<PathBuf> {
            self.base.clone()
        }
        fn current_dir(&self) -> Option<PathBuf> {
            self.cwd.clone()
        }
        fn saved_install_path(&self) -> Option<String> {
            self.saved.clone()
        }
        fn registry_string(
            &self,
            hive: Hive,
            view: View,
            key: &str,
            value: &str,
        ) -> Option<String> {
            self.registry
                .get(&(hive, view, key.to_lowercase(), value.to_lowercase()))
                .cloned()
        }
        fn program_files_x86(&self) -> Option<PathBuf> {
            self.program_files.clone()
        }
        fn steam_client_folders(&self) -> Vec<PathBuf> {
            self.steam_folders.clone()
        }
        fn start_menu_programs(&self) -> Vec<PathBuf> {
            self.start_menu.clone()
        }
    }

    fn game_dir(root: &Path, relative: &str) -> PathBuf {
        let dir = root.join(relative);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("W3DZH.big"), "x").unwrap();
        fs::write(dir.join("Generals.exe"), "x").unwrap();
        dir
    }

    const STEAM_DIR: &str = "Command & Conquer Generals - Zero Hour";

    fn generals_dir(root: &Path, relative: &str) -> PathBuf {
        let dir = root.join(relative);
        fs::create_dir_all(&dir).unwrap();
        for name in GENERALS_DATA_FILES {
            fs::write(dir.join(name), "x").unwrap();
        }
        fs::write(dir.join("generals.exe"), "x").unwrap();
        dir
    }

    fn origins(found: &[Candidate]) -> Vec<Origin> {
        found.iter().map(|c| c.origin).collect()
    }

    /// The folders the elevated helper may open come only from `HKLM` records (both views),
    /// never from HKCU, Steam's user records, the saved path, the launcher's or current folder.
    #[test]
    fn machine_game_folders_come_only_from_hklm_records() {
        let tmp = tempfile::tempdir().unwrap();
        let zero_hour = game_dir(tmp.path(), "machine/Zero Hour");
        let generals = generals_dir(tmp.path(), "machine64/Command and Conquer Generals");
        let user_only = game_dir(tmp.path(), "user/Zero Hour");
        let saved = game_dir(tmp.path(), "saved/Zero Hour");
        let base = game_dir(tmp.path(), "base");
        let steam = tmp.path().join("Steam");
        game_dir(&steam, &format!("steamapps/common/{STEAM_DIR}"));
        generals_dir(&steam, "steamapps/common/Command and Conquer Generals");
        let mut fake = Fake {
            base: Some(base),
            cwd: Some(saved.clone()),
            saved: Some(saved.to_string_lossy().into_owned()),
            program_files: Some(tmp.path().to_path_buf()),
            ..Fake::default()
        };
        let zh_key = r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour";
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            zh_key,
            "InstallPath",
            &zero_hour.to_string_lossy(),
        );
        fake.reg(
            Hive::LocalMachine,
            View::Registry64,
            r"SOFTWARE\Electronic Arts\EA Games\Generals",
            "InstallPath",
            &generals.to_string_lossy(),
        );
        // HKCU holds the same key names (user-writable): never read.
        for view in [View::Default, View::Registry32, View::Registry64] {
            fake.reg(
                Hive::CurrentUser,
                view,
                zh_key,
                "InstallPath",
                &user_only.to_string_lossy(),
            );
        }
        fake.reg(
            Hive::CurrentUser,
            View::Default,
            r"Software\Valve\Steam",
            "SteamPath",
            &steam.to_string_lossy(),
        );
        // A non-game folder named by HKLM is not a game folder.
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer The First Decade",
            "zh_folder",
            &tmp.path().join("empty").to_string_lossy(),
        );
        std::fs::create_dir_all(tmp.path().join("empty")).unwrap();
        let found = machine_game_folders(&fake);
        assert_eq!(paths(&found), [zero_hour.clone(), generals.clone()]);
        assert_eq!(
            found.iter().map(|c| c.game).collect::<Vec<_>>(),
            [Game::ZeroHour, Game::Generals]
        );
        assert_eq!(game_of_folder(&zero_hour), Some(Game::ZeroHour));
        assert_eq!(game_of_folder(&generals), Some(Game::Generals));
        assert_eq!(game_of_folder(&tmp.path().join("empty")), None);
        // The machine's own records never answer a non-HKLM read.
        assert_eq!(
            MachineRecords.registry_string(
                Hive::CurrentUser,
                View::Default,
                r"Software\Valve\Steam",
                "SteamPath"
            ),
            None
        );
        assert_eq!(MachineRecords.saved_install_path(), None);
        assert_eq!(MachineRecords.base_dir(), None);
    }

    #[test]
    fn generals_is_found_from_each_record_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let retail = generals_dir(tmp.path(), "retail/Command and Conquer Generals");
        let decade = generals_dir(tmp.path(), "decade/Generals");
        let ea_root = tmp.path().join("ea");
        let ea = generals_dir(&ea_root, "Command and Conquer Generals");
        let steam = tmp.path().join("Steam");
        let steam_game = generals_dir(&steam, "steamapps/common/Command & Conquer Generals");
        let mut fake = Fake::default();
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Generals",
            "InstallPath",
            &retail.to_string_lossy(),
        );
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer The First Decade",
            "gr_folder",
            &decade.to_string_lossy(),
        );
        fake.reg(
            Hive::LocalMachine,
            View::Registry64,
            r"SOFTWARE\EA Games\Command and Conquer Generals Zero Hour",
            "Install Dir",
            &ea_root.to_string_lossy(),
        );
        fake.reg(
            Hive::CurrentUser,
            View::Default,
            r"Software\Valve\Steam",
            "SteamPath",
            &steam.to_string_lossy(),
        );
        let found = find_generals_candidates(&fake, STEAM_DIR);
        assert_eq!(paths(&found), [retail, decade, ea, steam_game]);
        assert_eq!(
            origins(&found),
            [
                Origin::EaRegistry,
                Origin::FirstDecade,
                Origin::EaApp,
                Origin::Steam
            ]
        );
        assert!(found.iter().all(|c| c.game == Game::Generals));
    }

    #[test]
    fn generals_beside_a_registered_zero_hour_and_inside_the_steam_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let zero_hour = game_dir(
            tmp.path(),
            "EA Games/Command and Conquer Generals Zero Hour",
        );
        let beside = generals_dir(tmp.path(), "EA Games/Command and Conquer Generals");
        let steam = tmp.path().join("Steam");
        let inside = generals_dir(
            &steam,
            &format!("steamapps/common/{STEAM_DIR}/Command and Conquer Generals"),
        );
        let mut fake = Fake {
            program_files: Some(tmp.path().to_path_buf()),
            ..Default::default()
        };
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour",
            "InstallPath",
            &zero_hour.to_string_lossy(),
        );
        let found = find_generals_candidates(&fake, STEAM_DIR);
        assert_eq!(paths(&found), [beside, inside]);
        assert_eq!(origins(&found), [Origin::EaRegistry, Origin::Steam]);
    }

    #[test]
    fn a_zero_hour_folder_is_not_generals() {
        let tmp = tempfile::tempdir().unwrap();
        let zero_hour = game_dir(tmp.path(), "zh");
        let also_generals = generals_dir(tmp.path(), "app");
        let mut fake = Fake {
            base: Some(also_generals.clone()),
            cwd: Some(also_generals.clone()),
            saved: Some(also_generals.to_string_lossy().into_owned()),
            ..Default::default()
        };
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Generals",
            "InstallPath",
            &zero_hour.to_string_lossy(),
        );
        assert!(find_generals_candidates(&fake, STEAM_DIR).is_empty());
    }

    #[test]
    fn the_first_decade_and_the_steam_only_key_name_their_source() {
        let tmp = tempfile::tempdir().unwrap();
        let decade = game_dir(tmp.path(), "decade");
        let steam = game_dir(tmp.path(), "steam");
        let mut fake = Fake::default();
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer The First Decade",
            "zh_folder",
            &decade.to_string_lossy(),
        );
        fake.reg(
            Hive::LocalMachine,
            View::Registry64,
            r"SOFTWARE\Electronic Arts\EA Games\ZeroHour",
            "InstallPath",
            &steam.to_string_lossy(),
        );
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [decade, steam]);
        assert_eq!(origins(&found), [Origin::FirstDecade, Origin::Steam]);
    }

    #[test]
    fn generals_setup_validation_wants_generals_files() {
        let tmp = tempfile::tempdir().unwrap();
        let generals = generals_dir(tmp.path(), "Generals");
        assert_eq!(
            validate_game_directory(Game::Generals, &generals.to_string_lossy()),
            Ok(generals.clone())
        );
        let zero_hour = game_dir(tmp.path(), "ZH");
        assert_eq!(
            validate_generals_directory(&zero_hour.to_string_lossy()),
            Err(DirectoryError::NotGenerals(GeneralsProblem::ZeroHourFiles))
        );
        assert_eq!(
            validate_game_directory(Game::ZeroHour, &generals.to_string_lossy()),
            Err(DirectoryError::MissingGameFiles)
        );
        assert_eq!(
            validate_game_directory(Game::ZeroHour, &zero_hour.to_string_lossy()),
            Ok(zero_hour)
        );
        assert_eq!(
            validate_generals_directory(" "),
            Err(DirectoryError::Required)
        );
    }

    fn zh_generals(zero_hour: &Path) -> PathBuf {
        let dir = zero_hour.join(ZERO_HOUR_GENERALS_FOLDER);
        fs::create_dir_all(&dir).unwrap();
        for name in GENERALS_DATA_FILES {
            fs::write(dir.join(name), "x").unwrap();
        }
        dir
    }

    /// A folder is Generals by its archives alone, so ZH_Generals counts wherever it is, while
    /// `zero_hour_of_generals` still names only the Zero Hour folder around it.
    #[test]
    fn zh_generals_counts_as_generals_by_its_archives() {
        let tmp = tempfile::tempdir().unwrap();
        let zero_hour = game_dir(tmp.path(), "ZH");
        let inside = zh_generals(&zero_hour);
        assert_eq!(
            validate_generals_directory(&inside.to_string_lossy()),
            Ok(inside.clone())
        );
        assert_eq!(zero_hour_of_generals(&inside), Some(zero_hour.as_path()));
        let loose = zh_generals(&tmp.path().join("Other"));
        assert_eq!(
            validate_generals_directory(&loose.to_string_lossy()),
            Ok(loose.clone())
        );
        assert_eq!(zero_hour_of_generals(&loose), None);
        fs::remove_file(loose.join("Maps.big")).unwrap();
        assert_eq!(
            validate_generals_directory(&loose.to_string_lossy()),
            Err(DirectoryError::NotGenerals(GeneralsProblem::Missing(
                "Maps.big"
            )))
        );
    }

    /// Steam ships `maps.big`, and the client matches names without case on every system.
    #[test]
    fn retail_files_are_matched_without_case() {
        let tmp = tempfile::tempdir().unwrap();
        let generals = generals_dir(tmp.path(), "Generals");
        fs::rename(generals.join("Maps.big"), generals.join("maps.big")).unwrap();
        assert_eq!(
            validate_generals_directory(&generals.to_string_lossy()),
            Ok(generals.clone())
        );
        fs::write(generals.join("inizh.big"), "x").unwrap();
        assert_eq!(
            check_generals_data(&generals, None),
            Err(GeneralsProblem::ZeroHourFiles)
        );
    }

    #[test]
    fn steam_zh_generals_is_found_after_any_real_generals() {
        let tmp = tempfile::tempdir().unwrap();
        let steam = tmp.path().join("Steam");
        let zero_hour = game_dir(&steam, &format!("steamapps/common/{STEAM_DIR}"));
        let inside = zh_generals(&zero_hour);
        let fake = Fake {
            program_files: Some(tmp.path().to_path_buf()),
            ..Default::default()
        };
        assert_eq!(
            paths(&find_generals_candidates(&fake, STEAM_DIR)),
            std::slice::from_ref(&inside)
        );
        let real = generals_dir(&steam, "steamapps/common/Command and Conquer Generals");
        assert_eq!(
            paths(&find_generals_candidates(&fake, STEAM_DIR)),
            [real, inside]
        );
    }

    /// The Generals data rule on each layout: all five archives make Generals data, Zero Hour
    /// loads its own ZH_Generals first, and the Generals game takes a real Generals folder first
    /// with ZH_Generals only as the last fallback.
    #[test]
    fn the_generals_data_rule_holds_for_every_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let steam = tmp.path().join("Steam");
        let fake = Fake {
            program_files: Some(tmp.path().to_path_buf()),
            ..Default::default()
        };
        // Steam with ZH_Generals only: both games use it.
        let zero_hour = game_dir(&steam, &format!("steamapps/common/{STEAM_DIR}"));
        let inside = zh_generals(&zero_hour);
        assert_eq!(
            paths(&find_generals_candidates(&fake, STEAM_DIR)),
            std::slice::from_ref(&inside)
        );
        assert_eq!(
            zero_hour_generals_data(&zero_hour, &inside),
            Some(inside.clone())
        );
        // Steam with both games: Generals takes the real folder, Zero Hour keeps ZH_Generals.
        let real = generals_dir(&steam, "steamapps/common/Command and Conquer Generals");
        let generals = find_generals_candidates(&fake, STEAM_DIR);
        assert_eq!(paths(&generals), [real.clone(), inside.clone()]);
        assert_eq!(
            zero_hour_generals_data(&zero_hour, &generals[0].path),
            Some(inside.clone())
        );
        // A ZH_Generals that lost an archive is skipped, and Zero Hour loads the Generals folder.
        fs::remove_file(inside.join("Textures.big")).unwrap();
        assert_eq!(
            check_generals_data(&inside, None),
            Err(GeneralsProblem::Missing("Textures.big"))
        );
        assert_eq!(
            paths(&find_generals_candidates(&fake, STEAM_DIR)),
            std::slice::from_ref(&real)
        );
        assert_eq!(
            zero_hour_generals_data(&zero_hour, &real),
            Some(real.clone())
        );

        // The EA app, The First Decade, a retail disc and a repack are plain Generals folders.
        for name in ["ea", "decade", "retail", "repack"] {
            let folder = generals_dir(tmp.path(), name);
            assert_eq!(
                check_generals_data(&folder, Some(&zero_hour)),
                Ok(()),
                "{name}"
            );
        }
        // Presence only: an empty archive still counts, a missing one never does.
        let repack = tmp.path().join("repack");
        fs::write(repack.join("W3D.big"), "").unwrap();
        assert_eq!(check_generals_data(&repack, None), Ok(()));
        fs::remove_file(repack.join("Terrain.big")).unwrap();
        assert_eq!(
            check_generals_data(&repack, None),
            Err(GeneralsProblem::Missing("Terrain.big"))
        );
        // Both games merged in one folder, a Zero Hour INI archive, a folder holding Zero Hour.
        let merged = generals_dir(tmp.path(), "merged");
        fs::write(merged.join("W3DZH.big"), "x").unwrap();
        assert_eq!(
            check_generals_data(&merged, None),
            Err(GeneralsProblem::ZeroHourFiles)
        );
        let ini_zh = generals_dir(tmp.path(), "inizh");
        fs::write(ini_zh.join("INIZH.big"), "x").unwrap();
        assert_eq!(
            check_generals_data(&ini_zh, None),
            Err(GeneralsProblem::ZeroHourFiles)
        );
        let outer = generals_dir(tmp.path(), "Outer");
        let held = game_dir(&outer, "Zero Hour");
        assert_eq!(
            check_generals_data(&outer, Some(&held)),
            Err(GeneralsProblem::HoldsZeroHour)
        );
        assert_eq!(
            check_generals_data(&outer, Some(&outer)),
            Err(GeneralsProblem::HoldsZeroHour)
        );
        assert_eq!(zero_hour_generals_data(&held, &outer), None);
        // A stale path is missing its first archive.
        assert_eq!(
            check_generals_data(&tmp.path().join("gone"), None),
            Err(GeneralsProblem::Missing("INI.big"))
        );
    }

    /// The ZH_Generals of a Zero Hour folder the registry names is the last Generals fallback.
    #[test]
    fn a_registered_zero_hour_adds_its_zh_generals_last() {
        let tmp = tempfile::tempdir().unwrap();
        let zero_hour = game_dir(tmp.path(), "Games/Zero Hour");
        let inside = zh_generals(&zero_hour);
        let real = generals_dir(tmp.path(), "Games/Command and Conquer Generals");
        let mut fake = Fake::default();
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour",
            "InstallPath",
            &zero_hour.to_string_lossy(),
        );
        assert_eq!(
            paths(&find_generals_candidates(&fake, STEAM_DIR)),
            [real, inside]
        );
    }

    fn paths(found: &[Candidate]) -> Vec<PathBuf> {
        found.iter().map(|c| c.path.clone()).collect()
    }

    #[test]
    fn nothing_found_falls_back_to_the_app_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let fake = Fake {
            base: Some(tmp.path().to_path_buf()),
            ..Default::default()
        };
        assert!(find_candidates(&fake, "W3DZH.big", STEAM_DIR).is_empty());
        assert_eq!(find(&fake, "W3DZH.big", STEAM_DIR), tmp.path());
        assert!(!has_game_installation(tmp.path(), "W3DZH.big"));
    }

    #[test]
    fn candidate_order_is_app_saved_registry_cwd_steam() {
        let tmp = tempfile::tempdir().unwrap();
        let app = game_dir(tmp.path(), "app");
        let saved = game_dir(tmp.path(), "saved");
        let ea = game_dir(tmp.path(), "ea");
        let cwd = game_dir(tmp.path(), "cwd");
        let steam_root = tmp.path().join("Steam");
        let steam_game = game_dir(&steam_root, &format!("steamapps/common/{STEAM_DIR}"));
        let mut fake = Fake {
            base: Some(app.clone()),
            saved: Some(saved.to_string_lossy().into_owned()),
            cwd: Some(cwd.clone()),
            program_files: Some(tmp.path().to_path_buf()),
            ..Default::default()
        };
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour",
            "InstallPath",
            &ea.to_string_lossy(),
        );
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [app, saved, ea, cwd, steam_game]);
        assert!(found.iter().all(|c| c.game == Game::ZeroHour));
        assert_eq!(
            origins(&found),
            [
                Origin::AppFolder,
                Origin::Saved,
                Origin::EaRegistry,
                Origin::CurrentFolder,
                Origin::Steam
            ]
        );
    }

    /// The folder stays where the EA key put it in the order.
    #[test]
    fn a_steam_folder_the_ea_key_also_names_is_labelled_steam() {
        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("Steam");
        let steam_game = game_dir(&steam_root, &format!("steamapps/common/{STEAM_DIR}"));
        let saved = game_dir(tmp.path(), "saved");
        let mut fake = Fake {
            saved: Some(saved.to_string_lossy().into_owned()),
            program_files: Some(tmp.path().to_path_buf()),
            ..Default::default()
        };
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour",
            "InstallPath",
            // As the EA key often holds it: a trailing separator.
            &format!("{}\\", steam_game.to_string_lossy()),
        );
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [saved, steam_game]);
        assert_eq!(origins(&found), [Origin::Saved, Origin::Steam]);
    }

    const EA_ZH_KEY: &str =
        r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour";

    /// As GenPatcher decides it: an EA-key folder inside a Steam library is Steam's, even when the
    /// library itself was not found (another drive, a renamed game folder).
    #[test]
    fn an_ea_key_folder_in_a_steam_library_is_steam() {
        let tmp = tempfile::tempdir().unwrap();
        let game = game_dir(
            tmp.path(),
            "Other Library/SteamApps/common/Zero Hour renamed",
        );
        let mut fake = Fake::default();
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            EA_ZH_KEY,
            "InstallPath",
            &game.to_string_lossy(),
        );
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [game]);
        assert_eq!(origins(&found), [Origin::Steam]);
    }

    /// Steam's app manifest names the folder of a renamed install, and a name that leaves `common` is ignored.
    #[test]
    fn the_steam_app_manifest_names_the_zero_hour_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let steam = tmp.path().join("Steam");
        let game = game_dir(&steam, "steamapps/common/ZH Renamed");
        let manifest = steam.join("steamapps").join("appmanifest_2732960.acf");
        fs::write(
            &manifest,
            "\"AppState\"\n{\n\t\"appid\"\t\t\"2732960\"\n\t\"installdir\"\t\t\"ZH Renamed\"\n}\n",
        )
        .unwrap();
        let fake = Fake {
            program_files: Some(tmp.path().to_path_buf()),
            ..Default::default()
        };
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [game]);
        assert_eq!(origins(&found), [Origin::Steam]);

        game_dir(tmp.path(), "outside");
        fs::write(
            &manifest,
            "\"AppState\"\n{\n\t\"installdir\"\t\t\"..\\\\..\\\\..\\\\outside\"\n}\n",
        )
        .unwrap();
        assert!(find_candidates(&fake, "W3DZH.big", STEAM_DIR).is_empty());
    }

    /// "Retail disc" needs the disc installer's Start menu shortcut, as in GenPatcher.
    /// A plain EA-key folder without it is only "Windows registry".
    #[test]
    fn retail_disc_needs_the_disc_installers_shortcut() {
        let tmp = tempfile::tempdir().unwrap();
        let game = game_dir(tmp.path(), "EA Games");
        let programs = tmp.path().join("Programs");
        let mut fake = Fake {
            start_menu: vec![tmp.path().join("Common Programs"), programs.clone()],
            ..Default::default()
        };
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            EA_ZH_KEY,
            "InstallPath",
            &game.to_string_lossy(),
        );
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(origins(&found), [Origin::EaRegistry]);

        let folder = programs.join(r"EA Games\Command & Conquer(TM) Generäle");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Technischer Kundendienst.lnk"), "link").unwrap();
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [game]);
        assert_eq!(origins(&found), [Origin::RetailDisc]);
    }

    /// The EA app names Zero Hour after the Generals folder: "<Generals folder> Zero Hour".
    #[test]
    fn zero_hour_beside_generals_is_found_by_the_generals_folders_name() {
        let tmp = tempfile::tempdir().unwrap();
        let generals = generals_dir(tmp.path(), "C&C Generals");
        let zero_hour = game_dir(tmp.path(), "C&C Generals Zero Hour");
        let mut fake = Fake::default();
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Generals",
            "InstallPath",
            &generals.to_string_lossy(),
        );
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [zero_hour]);
    }

    #[test]
    fn first_valid_candidate_wins_and_invalid_ones_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let empty = tmp.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let good = game_dir(tmp.path(), "good");
        let fake = Fake {
            base: Some(empty),
            saved: Some(format!("  \"{}\"  ", good.display())),
            ..Default::default()
        };
        assert_eq!(find(&fake, "W3DZH.big", STEAM_DIR), good);
    }

    #[test]
    fn file_paths_resolve_to_their_directory_and_duplicates_collapse() {
        let tmp = tempfile::tempdir().unwrap();
        let good = game_dir(tmp.path(), "good");
        let mut fake = Fake {
            base: Some(good.clone()),
            saved: Some(good.join("Generals.exe").to_string_lossy().into_owned()),
            cwd: Some(PathBuf::from(good.to_string_lossy().to_uppercase())),
            ..Default::default()
        };
        fake.reg(
            Hive::LocalMachine,
            View::Registry64,
            r"SOFTWARE\Electronic Arts\EA Games\ZeroHour",
            "installpath",
            &format!("{}\\", good.display()),
        );
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [good]);
    }

    #[test]
    fn registry_32_bit_view_precedes_the_64_bit_view() {
        let tmp = tempfile::tempdir().unwrap();
        let a = game_dir(tmp.path(), "view32");
        let b = game_dir(tmp.path(), "view64");
        let key = r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour";
        let mut fake = Fake::default();
        fake.reg(
            Hive::LocalMachine,
            View::Registry64,
            key,
            "InstallPath",
            &b.to_string_lossy(),
        );
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            key,
            "InstallPath",
            &a.to_string_lossy(),
        );
        assert_eq!(
            paths(&find_candidates(&fake, "W3DZH.big", STEAM_DIR)),
            [a, b]
        );
    }

    #[test]
    fn first_decade_and_origin_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let decade = game_dir(tmp.path(), "decade");
        let origin_root = tmp.path().join("origin");
        let origin_game = game_dir(&origin_root, "Command and Conquer Generals Zero Hour");
        let mut fake = Fake::default();
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\Electronic Arts\EA Games\Command and Conquer The First Decade",
            "zh_folder",
            &decade.to_string_lossy(),
        );
        fake.reg(
            Hive::LocalMachine,
            View::Registry32,
            r"SOFTWARE\EA Games\Command and Conquer Generals Zero Hour",
            "Install Dir",
            &origin_root.to_string_lossy(),
        );
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [decade, origin_game]);
        assert_eq!(found[1].origin, Origin::EaApp);
    }

    #[test]
    fn generals_key_yields_zero_hour_siblings() {
        let tmp = tempfile::tempdir().unwrap();
        let generals = tmp
            .path()
            .join("EA Games")
            .join("Command and Conquer Generals");
        fs::create_dir_all(&generals).unwrap();
        let sibling = game_dir(
            tmp.path(),
            "EA Games/Command and Conquer Generals Zero Hour",
        );
        let amp = game_dir(
            tmp.path(),
            "EA Games/Command & Conquer Generals - Zero Hour",
        );
        let mut fake = Fake::default();
        fake.reg(
            Hive::LocalMachine,
            View::Registry64,
            r"SOFTWARE\Electronic Arts\EA Games\Generals",
            "InstallPath",
            &generals.to_string_lossy(),
        );
        assert_eq!(
            paths(&find_candidates(&fake, "W3DZH.big", STEAM_DIR)),
            [sibling, amp]
        );
    }

    #[test]
    fn steam_roots_and_library_folders_are_searched() {
        let tmp = tempfile::tempdir().unwrap();
        let steam = tmp.path().join("Steam");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        let library = tmp.path().join("Games Library");
        let game = game_dir(&library, &format!("steamapps/common/{STEAM_DIR}"));
        let escaped = library.to_string_lossy().replace('\\', "\\\\");
        fs::write(
            steam.join("steamapps").join("libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"Path\"\t\"{escaped}\"\n\t}}\n}}\n",
                steam.to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        let mut fake = Fake::default();
        // Forward slashes, as Steam writes SteamPath.
        fake.reg(
            Hive::CurrentUser,
            View::Default,
            r"Software\Valve\Steam",
            "SteamPath",
            &steam.to_string_lossy().replace('\\', "/"),
        );
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [game]);
        assert_eq!(found[0].origin, Origin::Steam);
    }

    #[test]
    fn the_steam_client_folders_are_searched() {
        let tmp = tempfile::tempdir().unwrap();
        let steam = tmp.path().join("Steam");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        let library = tmp.path().join("Games Library");
        let zero_hour = game_dir(&library, &format!("steamapps/common/{STEAM_DIR}"));
        let generals = generals_dir(&library, "steamapps/common/Command and Conquer Generals");
        fs::write(
            steam.join("steamapps").join("libraryfolders.vdf"),
            format!(
                "\"path\"\t\"{}\"",
                library.to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        let fake = Fake {
            steam_folders: vec![steam],
            ..Default::default()
        };
        let found = find_candidates(&fake, "W3DZH.big", STEAM_DIR);
        assert_eq!(paths(&found), [zero_hour]);
        assert_eq!(origins(&found), [Origin::Steam]);
        let found = find_generals_candidates(&fake, STEAM_DIR);
        assert_eq!(paths(&found), [generals]);
        assert_eq!(origins(&found), [Origin::Steam]);
    }

    /// The machine-wide Steam key is read in both registry views by name, so a 32-bit launcher
    /// (whose default view is the redirected one) finds a 32-bit or a 64-bit Steam alike.
    #[test]
    fn the_machine_steam_key_is_read_in_both_views() {
        for view in [View::Registry32, View::Registry64] {
            let tmp = tempfile::tempdir().unwrap();
            let steam = tmp.path().join("Steam");
            let game = game_dir(&steam, &format!("steamapps/common/{STEAM_DIR}"));
            let mut fake = Fake::default();
            fake.reg(
                Hive::LocalMachine,
                view,
                r"SOFTWARE\Valve\Steam",
                "InstallPath",
                &steam.to_string_lossy(),
            );
            assert_eq!(
                paths(&find_candidates(&fake, "W3DZH.big", STEAM_DIR)),
                [game],
                "{view:?}"
            );
        }
    }

    #[test]
    fn program_files_steam_is_a_last_resort_root() {
        let tmp = tempfile::tempdir().unwrap();
        let game = game_dir(
            &tmp.path().join("Steam"),
            &format!("steamapps/common/{STEAM_DIR}"),
        );
        let fake = Fake {
            program_files: Some(tmp.path().to_path_buf()),
            ..Default::default()
        };
        assert_eq!(
            paths(&find_candidates(&fake, "W3DZH.big", STEAM_DIR)),
            [game]
        );
    }

    #[test]
    fn vdf_parser_handles_escapes_case_and_noise() {
        let vdf = "\"libraryfolders\" { \"0\" { \"path\" \"C:\\\\Program Files (x86)\\\\Steam\" \"label\" \"\" }\n \"1\" { \"PATH\"   \"D:\\\\SteamLibrary\" \"apps\" { \"3\" \"1\" } } }";
        assert_eq!(
            parse_library_paths(vdf),
            [r"C:\Program Files (x86)\Steam", r"D:\SteamLibrary"]
        );
        assert!(parse_library_paths("").is_empty());
        assert!(parse_library_paths("\"path\" \"\"").is_empty());
    }

    #[test]
    fn non_ascii_paths_are_supported() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = game_dir(tmp.path(), "Spiele für Mäuse");
        let fake = Fake {
            saved: Some(dir.to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert_eq!(find(&fake, "W3DZH.big", STEAM_DIR), dir);
    }

    #[test]
    fn persist_only_when_valid() {
        let tmp = tempfile::tempdir().unwrap();
        let store =
            crate::game::paths::AppPaths::with_data_dir(&tmp.path().join("state")).install_store();
        let empty = tmp.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(!persist_if_valid(store.as_ref(), &empty, "W3DZH.big").unwrap());
        assert_eq!(store.get(), None);
        let good = game_dir(tmp.path(), "good");
        assert!(persist_if_valid(store.as_ref(), &good, "W3DZH.big").unwrap());
        assert_eq!(
            store.get().as_deref(),
            Some(good.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn local_absolute_directory_rules_of_this_platform() {
        for ok in ["Games/Zero Hour", "x", "Games/ZH/", "a b/c-d_e", ""] {
            let ok = on_drive_root(ok);
            assert!(is_local_absolute_directory(&ok), "{ok}");
        }
        for bad in [
            "Games/../x",
            "Games/./x",
            "Games/x.",
            "Games/x /y",
            "Gam:es",
            "Ga*mes",
            "Ga?mes",
            "Ga\"mes",
            "Ga<mes",
            "Ga|mes",
            "Ga\u{7}mes",
        ] {
            let bad = on_drive_root(bad);
            assert!(!is_local_absolute_directory(&bad), "{bad:?}");
        }
        for bad in ["", "Games", r"\\server\share\x", r"\\?\C:\x"] {
            assert!(!is_local_absolute_directory(bad), "{bad:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn local_absolute_directory_rules() {
        for ok in [
            r"C:\Games\Zero Hour",
            r"d:\x",
            r"C:\Games\ZH\",
            r"C:\a b\c-d_e",
            r"C:\",
        ] {
            assert!(is_local_absolute_directory(ok), "{ok}");
        }
        for bad in [
            "",
            r"C:Games",
            r"\\server\share\x",
            r"C:/Games/x",
            r"C:\Games\..\x",
            r"C:\Games\.\x",
            r"C:\Games\x.",
            r"C:\Games\x \y",
            r"C:\Gam:es",
            r"C:\Ga*mes",
            r"C:\Ga?mes",
            "C:\\Ga\"mes",
            "C:\\Ga<mes",
            r"C:\Ga|mes",
            "C:\\Ga\u{7}mes",
            r"1:\Games",
        ] {
            assert!(!is_local_absolute_directory(bad), "{bad:?}");
        }
    }

    #[test]
    fn setup_validation_accepts_a_complete_install() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = game_dir(tmp.path(), "ZH");
        let with_separator = format!("{}{}", dir.display(), std::path::MAIN_SEPARATOR);
        let validated = validate_setup_directory(&with_separator).unwrap();
        assert_eq!(validated, dir);
    }

    #[test]
    fn setup_validation_rejects_each_failure() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            validate_setup_directory("  "),
            Err(DirectoryError::Required)
        );
        assert_eq!(
            validate_setup_directory("."),
            Err(DirectoryError::NotLocalAbsolute)
        );
        assert_eq!(
            validate_setup_directory(r"\\server\share"),
            Err(DirectoryError::NotLocalAbsolute)
        );
        let doubled_root = format!("{}{}", drive_root().display(), std::path::MAIN_SEPARATOR);
        assert_eq!(
            validate_setup_directory(&doubled_root),
            Err(DirectoryError::DriveRoot)
        );
        let missing = tmp.path().join("nope");
        assert_eq!(
            validate_setup_directory(&missing.to_string_lossy()),
            Err(DirectoryError::MissingGameFiles)
        );
        let partial = tmp.path().join("partial");
        fs::create_dir_all(&partial).unwrap();
        fs::write(partial.join("W3DZH.big"), "x").unwrap();
        assert_eq!(
            validate_setup_directory(&partial.to_string_lossy()),
            Err(DirectoryError::MissingGameFiles)
        );
        fs::write(partial.join("Generals.exe"), "").unwrap();
        assert_eq!(
            validate_setup_directory(&partial.to_string_lossy()),
            Err(DirectoryError::MissingGameFiles),
            "zero-length files are rejected"
        );
    }

    #[cfg(windows)]
    fn real(path: &Path) -> PathBuf {
        let full = fs::canonicalize(path).unwrap();
        PathBuf::from(
            full.to_string_lossy()
                .strip_prefix(r"\\?\")
                .unwrap_or_default(),
        )
    }

    #[cfg(windows)]
    #[test]
    fn setup_validation_resolves_a_junction_to_its_real_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let target = game_dir(tmp.path(), "real");
        let link = tmp.path().join("link");
        if crate::platform::junction::create(&link, &target).is_err() {
            return;
        }
        assert_eq!(
            validate_setup_directory(&link.to_string_lossy()),
            Ok(real(&target))
        );
        assert_eq!(entered_link(&link.to_string_lossy()), Some(link.clone()));
        assert_eq!(entered_link(&target.to_string_lossy()), None);
        let nested = tmp.path().join("nested");
        if crate::platform::junction::create(&nested, tmp.path()).is_err() {
            return;
        }
        assert_eq!(
            validate_setup_directory(&nested.join("real").to_string_lossy()),
            Ok(real(&target))
        );
    }

    #[cfg(windows)]
    #[test]
    fn setup_validation_refuses_linked_game_files() {
        let tmp = tempfile::tempdir().unwrap();
        let store = game_dir(tmp.path(), "store");
        let dir = tmp.path().join("ZH");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Generals.exe"), "x").unwrap();
        if std::os::windows::fs::symlink_file(store.join("W3DZH.big"), dir.join("W3DZH.big"))
            .is_err()
        {
            return;
        }
        assert_eq!(
            validate_setup_directory(&dir.to_string_lossy()),
            Err(DirectoryError::MissingGameFiles)
        );
    }

    /// A read-only check against the real machine. Run it with `--ignored --nocapture`.
    #[test]
    #[ignore = "reads the real registry and file system"]
    fn real_machine_detection_is_read_only() {
        let paths =
            crate::game::paths::AppPaths::with_data_dir(Path::new("C:\\nonexistent-scratch"));
        let store = paths.install_store();
        let sources = SystemSources {
            store: store.as_ref(),
        };
        let found = find_candidates(&sources, "W3DZH.big", STEAM_DIR);
        for c in &found {
            println!("{:?} {}", c.origin, c.path.display());
        }
    }

    #[test]
    fn candidate_paths_match_on_ascii_case_only_and_not_on_spelling() {
        let same = |a: &str, b: &str| same_path(Path::new(a), Path::new(b));
        assert!(same(r"C:\Games\Zero", r"c:\games\ZERO"));
        assert!(!same(r"C:\Games\Zero", r"C:\Games\Zero\"));
        assert!(!same(r"C:\Games\Zero", r"C:/Games/Zero"));
        assert!(!same(r"C:\Games\.\Zero", r"C:\Games\Zero"));
        assert!(!same(r"\\?\C:\Games", r"C:\Games"));
        assert!(!same("C:\\Caf\u{c9}", "C:\\Caf\u{e9}"));
    }

    #[test]
    fn the_drive_root_of_this_platform_is_told_apart_from_a_path_that_is_not_local_absolute() {
        let root = drive_root().display().to_string();
        let separator = std::path::MAIN_SEPARATOR;
        for value in [
            root.clone(),
            format!("{root}{separator}"),
            format!("{root}{separator}{separator}"),
        ] {
            assert_eq!(
                validate_setup_directory(&value),
                Err(DirectoryError::DriveRoot),
                "{value}"
            );
        }
        for value in [on_drive_root("a/../b"), r"\\server\share\".to_owned()] {
            assert_eq!(
                validate_setup_directory(&value),
                Err(DirectoryError::NotLocalAbsolute),
                "{value}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn directories_that_are_not_local_absolute_or_are_a_drive_root_are_told_apart() {
        for value in ["C:", "c:/", r"\\server\share\", r"\\?\C:\", r"C:\a\..\b"] {
            assert_eq!(
                validate_setup_directory(value),
                Err(DirectoryError::NotLocalAbsolute),
                "{value}"
            );
        }
        for value in [r"C:\", r"C:\\", r"c:\\\", r"C:\\\\"] {
            assert_eq!(
                validate_setup_directory(value),
                Err(DirectoryError::DriveRoot),
                "{value}"
            );
        }
    }
}
