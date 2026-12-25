//! Install, user-data and GeneralsOnline detection.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::inicheck::engine::STANDARD_INI_ARCHIVE;
use crate::inicheck::win::{self, Hive, View};
use crate::platform::folder_provider::FolderProvider;
use crate::platform::profile::{self, Profile};

const EA: &str = "SOFTWARE\\Electronic Arts\\EA Games";

/// Steam app id of Zero Hour.
pub const STEAM_APP_ID: u32 = 2_732_960;

#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub dir: PathBuf,
    /// Where the install was found, such as a registry key, Steam or the command line.
    pub origin: String,
}

/// The registry keys are the CMake install-target keys of the original game builds.
const REGISTRY_KEYS: &[(&str, &str)] = &[
    ("Command and Conquer Generals Zero Hour", "InstallPath"),
    ("Command and Conquer The First Decade", "zh_folder"),
    ("ZeroHour", "installPath"),
];

pub fn looks_like_install(dir: &Path) -> bool {
    find_file_nocase(dir, STANDARD_INI_ARCHIVE).is_some()
}

pub fn find_file_nocase(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|e| e.path())
}

fn clean_path(raw: &str) -> Option<PathBuf> {
    let t = raw.trim().trim_matches('"').trim();
    if t.is_empty() {
        return None;
    }
    let p = PathBuf::from(t);
    p.is_absolute().then_some(p)
}

/// The Zero Hour engine reads this from HKCU, then HKLM, in a 32-bit view (WOW6432Node), as `GetStringFromGeneralsRegistry` does in GeneralsMD/.../System/registry.cpp:122-131.
pub fn generals_install_path_for_zh() -> Option<PathBuf> {
    let key = format!("{EA}\\Generals");
    for hive in [Hive::CurrentUser, Hive::LocalMachine] {
        if let Some(v) = win::reg_string(hive, View::Bits32, &key, "InstallPath") {
            return clean_path(&v);
        }
    }
    None
}

/// The Generals folder of the default Steam library, the client's last choice in `SteamFolder("generals")`.
pub fn generals_steam_folder_for_zh() -> Option<PathBuf> {
    let steam = win::reg_string(
        Hive::CurrentUser,
        View::Bits64,
        "Software\\Valve\\Steam",
        "SteamPath",
    )?;
    Some(
        PathBuf::from(steam.replace('/', "\\"))
            .join("steamapps\\common\\Command & Conquer Generals - Zero Hour\\ZH_Generals"),
    )
}

fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(v) = win::reg_string(
        Hive::CurrentUser,
        View::Bits64,
        "Software\\Valve\\Steam",
        "SteamPath",
    ) {
        roots.extend(clean_path(&v.replace('/', "\\")));
    }
    for view in [View::Bits32, View::Bits64] {
        if let Some(v) = win::reg_string(
            Hive::LocalMachine,
            view,
            "SOFTWARE\\Valve\\Steam",
            "InstallPath",
        ) {
            roots.extend(clean_path(&v));
        }
    }
    roots.push(PathBuf::from("C:\\Program Files (x86)\\Steam"));
    let mut out: Vec<PathBuf> = Vec::new();
    for r in roots {
        if !out.iter().any(|o| {
            o.to_string_lossy()
                .eq_ignore_ascii_case(&r.to_string_lossy())
        }) {
            out.push(r);
        }
    }
    out
}

pub fn parse_library_folders(vdf: &str) -> Vec<PathBuf> {
    vdf_values(vdf, "path")
        .into_iter()
        .map(|p| PathBuf::from(p.replace("\\\\", "\\")))
        .collect()
}

pub fn parse_installdir(acf: &str) -> Option<String> {
    vdf_values(acf, "installdir")
        .into_iter()
        .next()
        .map(|s| s.replace("\\\\", "\\"))
}

fn vdf_values(text: &str, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split('"').collect();
        // Splitting on quotes puts the key at index 1 and the value at index 3.
        if parts.len() >= 5 && parts[1].eq_ignore_ascii_case(key) {
            out.push(parts[3].to_string());
        }
    }
    out
}

fn steam_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in steam_roots() {
        let mut libs = vec![root.clone()];
        if let Ok(t) = std::fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")) {
            libs.extend(parse_library_folders(&t));
        }
        for lib in libs {
            let apps = lib.join("steamapps");
            let manifest = apps.join(format!("appmanifest_{}.acf", STEAM_APP_ID));
            if let Ok(t) = std::fs::read_to_string(&manifest)
                && let Some(dir) = parse_installdir(&t)
            {
                out.push(apps.join("common").join(dir));
            }
        }
    }
    out
}

/// All plausible Zero Hour installs, best first, de-duplicated.
pub fn discover() -> Vec<Candidate> {
    let mut found: Vec<Candidate> = Vec::new();
    let mut push = |dir: PathBuf, origin: String| {
        let key = dir
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        if looks_like_install(&dir)
            && !found.iter().any(|c| {
                c.dir
                    .to_string_lossy()
                    .trim_end_matches('\\')
                    .eq_ignore_ascii_case(&key)
            })
        {
            found.push(Candidate { dir, origin });
        }
    };
    for (sub, value) in REGISTRY_KEYS {
        for (hive, hname) in [(Hive::LocalMachine, "HKLM"), (Hive::CurrentUser, "HKCU")] {
            for view in [View::Bits32, View::Bits64] {
                if let Some(v) = win::reg_string(hive, view, &format!("{EA}\\{sub}"), value)
                    && let Some(p) = clean_path(&v)
                {
                    push(p, format!("registry {hname}\\...\\{sub}\\{value}"));
                }
            }
        }
    }
    for p in steam_candidates() {
        push(p, format!("Steam app {}", STEAM_APP_ID));
    }
    found
}

/// The user data folder is `<Documents>\<UserDataLeafName>\`, as in GlobalData.cpp:1132-1146.
pub fn user_data_dir() -> Option<PathBuf> {
    let docs = profile::Active::folder_provider().documents()?;
    let key = format!("{EA}\\Command and Conquer Generals Zero Hour");
    let default = "Command and Conquer Generals Zero Hour Data";
    let leaf = [Hive::CurrentUser, Hive::LocalMachine]
        .into_iter()
        .find_map(|h| win::reg_string(h, View::Bits32, &key, "UserDataLeafName"))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default.to_string());
    Some(docs.join(leaf.trim()))
}

pub const PATCH_FILE: &str = "500_900_CommunityPatch_CoreINI.big";

#[derive(Debug, Clone, Serialize)]
pub struct GeneralsOnlineInfo {
    /// Whether a GeneralsOnline client is found, as an exe in the game folder or data in the user folder.
    pub installed: bool,
    pub client_exes: Vec<String>,
    pub settings_file: Option<PathBuf>,
    /// Read from `data_packs.use_community_data_patch`, which defaults to true.
    pub patch_enabled: bool,
    pub settings_error: Option<String>,
    pub patch_path: PathBuf,
    pub patch_exists: bool,
    pub patch_size: Option<u64>,
    /// Last-modified date of the patch file as `YYYY-MM-DD` in UTC.
    pub patch_date: Option<String>,
}

/// The legacy `<game>\GeneralsOnline_settings.json` is migrated over `<UserData>\GeneralsOnlineData\settings.json` on start, as in GeneralsOnline_Settings.cpp:97-131.
/// `pack_folder` is the new client's game folder: the patch the launcher installed there as a data pack wins over the legacy Documents copy.
pub fn generals_online_info(
    game_dir: &Path,
    user_data: &Path,
    pack_folder: Option<&Path>,
) -> GeneralsOnlineInfo {
    let client_exes: Vec<String> = std::fs::read_dir(game_dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| {
                    let l = n.to_ascii_lowercase();
                    l.starts_with("genonline_") && l.ends_with(".exe")
                })
                .collect()
        })
        .unwrap_or_default();
    let mut client_exes = client_exes;
    // The `genonline_zerohour.exe` sorts first, then the rest by name.
    client_exes.sort_by_key(|n| {
        let rank =
            u8::from(!n.eq_ignore_ascii_case(&crate::game::detect::Game::ZeroHour.client_exe()));
        (rank, n.to_ascii_lowercase())
    });
    let legacy = game_dir.join("GeneralsOnline_settings.json");
    let modern = user_data.join("GeneralsOnlineData").join("settings.json");
    let settings_file = [legacy, modern].into_iter().find(|p| p.is_file());
    let mut patch_enabled = true;
    let mut settings_error = None;
    if let Some(f) = &settings_file {
        match std::fs::read_to_string(f)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).map_err(|e| e.to_string()))
        {
            Ok(v) => {
                if let Some(b) = v
                    .get("data_packs")
                    .and_then(|d| d.get("use_community_data_patch"))
                    .and_then(|b| b.as_bool())
                {
                    patch_enabled = b;
                }
            }
            Err(e) => settings_error = Some(e),
        }
    }
    let pack_patch = pack_folder.and_then(installed_pack_patch);
    let patch_path = pack_patch
        .clone()
        .unwrap_or_else(|| user_data.join("GeneralsOnlineGameData").join(PATCH_FILE));
    let patch_meta = std::fs::metadata(&patch_path).ok();
    let patch_size = patch_meta.as_ref().map(|m| m.len());
    let patch_date = patch_meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| {
            let (y, m, day, ..) = crate::inicheck::paths::civil_from_secs(d.as_secs());
            format!("{y:04}-{m:02}-{day:02}")
        });
    let installed = !client_exes.is_empty()
        || pack_patch.is_some()
        || user_data.join("GeneralsOnlineData").is_dir();
    GeneralsOnlineInfo {
        installed,
        client_exes,
        settings_file,
        patch_enabled,
        settings_error,
        patch_exists: patch_path.is_file(),
        patch_size,
        patch_date,
        patch_path,
    }
}

/// The newest `versions\community_patch@<v>\community_patch.gpk`, a BIG archive holding the verified patch bytes.
fn installed_pack_patch(game_folder: &Path) -> Option<PathBuf> {
    use crate::game::datapacks::{COMMUNITY_PATCH, PackName, newest, pack_archive};
    let version = newest(game_folder, COMMUNITY_PATCH)?;
    Some(pack_archive(
        game_folder,
        &PackName {
            name: COMMUNITY_PATCH.to_owned(),
            version,
        },
    ))
}

pub fn running_from(dir: &Path) -> Vec<String> {
    let prefix = dir
        .to_string_lossy()
        .trim_end_matches('\\')
        .to_ascii_lowercase()
        + "\\";
    win::running_process_images()
        .into_iter()
        .filter_map(|(name, full)| {
            let full = full?;
            full.to_string_lossy()
                .to_ascii_lowercase()
                .starts_with(&prefix)
                .then_some(name)
        })
        .collect()
}

/// Returns game processes running from these folders, or game-named processes whose path cannot be read.
pub fn game_running(dirs: &[&Path]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for d in dirs {
        out.extend(running_from(d));
    }
    // Processes whose path cannot be read, for example elevated ones, are matched by name.
    for (name, full) in win::running_process_images() {
        if full.is_some() {
            continue;
        }
        let l = name.to_ascii_lowercase();
        if (l == "game.dat"
            || l == "generals.exe"
            || l.starts_with("genonline_")
            || l == "eac_launch_genonline.exe"
            || l == "generalsv.exe"
            || l == "generalszh.exe")
            && !out.contains(&name)
        {
            out.push(name);
        }
    }
    // The tool itself is never counted, because it may live in the game folder.
    if let Some(me) = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
    {
        out.retain(|n| !n.eq_ignore_ascii_case(&me));
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_vdf() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n";
        assert_eq!(
            parse_library_folders(vdf),
            vec![
                PathBuf::from("C:\\Program Files (x86)\\Steam"),
                PathBuf::from("D:\\SteamLibrary")
            ]
        );
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"2732960\"\n\t\"installdir\"\t\t\"Command & Conquer Generals - Zero Hour\"\n}";
        assert_eq!(
            parse_installdir(acf).as_deref(),
            Some("Command & Conquer Generals - Zero Hour")
        );
    }

    #[test]
    fn go_settings_patch_flag() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        let ud = dir.path().join("ud");
        std::fs::create_dir_all(ud.join("GeneralsOnlineData")).unwrap();
        std::fs::create_dir_all(&game).unwrap();
        let info = generals_online_info(&game, &ud, None);
        assert!(info.installed && info.patch_enabled && !info.patch_exists);
        std::fs::write(
            ud.join("GeneralsOnlineData").join("settings.json"),
            r#"{"data_packs":{"use_community_data_patch":false}}"#,
        )
        .unwrap();
        assert!(!generals_online_info(&game, &ud, None).patch_enabled);
        // The legacy file in the game folder wins, because it is migrated over the new one.
        std::fs::write(
            game.join("GeneralsOnline_settings.json"),
            r#"{"data_packs":{"use_community_data_patch":true}}"#,
        )
        .unwrap();
        assert!(generals_online_info(&game, &ud, None).patch_enabled);
    }
}
