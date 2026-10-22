//! Control Bar Pro (porting spec 6.2, `ControlBarProService`).
//!
//! Detection, a launcher-owned install with rollback, and removal of exactly the files the
//! launcher installed. Like the C# launcher it writes into the game folder as the current user
//! (the manifest is `asInvoker`; there is no elevation here). A game folder that needs
//! administrator rights makes the install fail with the OS error and roll back.
//!
//! The package at `gentool.net` has no published hash or signature, and the C# launcher does not
//! verify one. This port keeps that parity (see the TODO in `docs/PORT_STATUS.md`); it does not
//! invent a hash. Hardening that is not in the C# code: the download and each extracted file are
//! capped at 1 GiB, and removal skips paths that pass through a file-system link.

use crate::{api::USER_AGENT, fsutil, log};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub const VERSION: &str = "1.2";
pub const DOWNLOAD_ROOT: &str = "https://www.gentool.net/download/controlbarpro/1.2";
const COMMON_FILE: &str = "340_ControlBarProZH.big";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const MAXIMUM_BYTES: u64 = 1024 * 1024 * 1024;

/// One resolution preset (`ControlBarProPreset`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub id: &'static str,
    pub display_name: &'static str,
    pub width: i32,
    pub height: i32,
    pub resolution_suffix: &'static str,
    pub asset_suffix: &'static str,
}

const fn preset(
    id: &'static str,
    display_name: &'static str,
    width: i32,
    height: i32,
    resolution_suffix: &'static str,
    asset_suffix: &'static str,
) -> Preset {
    Preset {
        id,
        display_name,
        width,
        height,
        resolution_suffix,
        asset_suffix,
    }
}

pub const PRESETS: [Preset; 5] = [
    preset("1280x720", "1280 x 720", 1280, 720, "720", "1080"),
    preset("1600x900", "1600 x 900", 1600, 900, "900", "1080"),
    preset("1920x1080", "1920 x 1080", 1920, 1080, "1080", "1080"),
    preset("2560x1440", "2560 x 1440", 2560, 1440, "1440", "2160"),
    preset("3840x2160", "3840 x 2160", 3840, 2160, "2160", "2160"),
];

pub fn find_preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id.eq_ignore_ascii_case(id))
}

/// `GetRecommendedPreset`: the minimum of `|pw - w| + 2 |ph - h|` (the first on a tie).
pub fn recommended_preset(width: i32, height: i32) -> &'static Preset {
    PRESETS
        .iter()
        .min_by_key(|p| {
            i64::from((p.width - width).abs()) + i64::from((p.height - height).abs()) * 2
        })
        .expect("the preset list is not empty")
}

/// `ControlBarProState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub installed: bool,
    pub partial: bool,
    pub preset_id: Option<&'static str>,
    pub managed_by_launcher: bool,
}

impl State {
    /// Present but not installed by this launcher: it must not be touched.
    pub fn externally_managed(&self) -> bool {
        !self.managed_by_launcher && (self.installed || self.partial)
    }
}

#[derive(Debug)]
pub enum ControlBarError {
    UnknownPreset,
    InstallationNotFound,
    /// Files of an installation the launcher did not make exist.
    NotOwned,
    Download(String),
    InvalidArchive(String),
    Io(io::Error),
}

impl std::fmt::Display for ControlBarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownPreset => f.write_str("Unknown Control Bar Pro preset"),
            Self::InstallationNotFound => {
                f.write_str("The Zero Hour installation could not be found")
            }
            Self::NotOwned => f.write_str(
                "An existing Control Bar Pro installation was found. The launcher will not overwrite files it does not manage.",
            ),
            Self::Download(message) => write!(f, "The download failed: {message}"),
            Self::InvalidArchive(message) => f.write_str(message),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ControlBarError {}

impl From<io::Error> for ControlBarError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// `control-bar-pro.json`. The C# serializer writes PascalCase names.
#[derive(Serialize, Deserialize)]
struct Management {
    #[serde(rename = "InstallDirectory", alias = "installDirectory")]
    install_directory: String,
    #[serde(rename = "Files", alias = "files", default)]
    files: Vec<String>,
}

fn package_file_names(preset: &Preset) -> Vec<String> {
    vec![
        COMMON_FILE.to_owned(),
        format!("340_ControlBarPro{}ZH.big", preset.resolution_suffix),
        format!("340_ControlBarProArt{}ZH.big", preset.asset_suffix),
        format!("340_ControlBarProData{}ZH.big", preset.asset_suffix),
        "339_ControlBarProHideIpZH.big.BAK".to_owned(),
        "339_ControlBarProHideMailZH.big.BAK".to_owned(),
    ]
}

/// Every file name any preset can leave behind, with its `.BAK` variant (`EnumerateKnownPaths`).
fn known_file_names() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    };
    for base in [
        COMMON_FILE,
        "339_ControlBarProHideIpZH.big",
        "339_ControlBarProHideMailZH.big",
    ] {
        add(base.to_owned());
        add(format!("{base}.BAK"));
    }
    for preset in &PRESETS {
        for base in [
            format!("340_ControlBarPro{}ZH.big", preset.resolution_suffix),
            format!("340_ControlBarProArt{}ZH.big", preset.asset_suffix),
            format!("340_ControlBarProData{}ZH.big", preset.asset_suffix),
        ] {
            add(format!("{base}.BAK"));
            add(base);
        }
    }
    names
}

fn clear_readonly(path: &Path) {
    if let Ok(metadata) = fs::metadata(path) {
        let mut permissions = metadata.permissions();
        if permissions.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = fs::set_permissions(path, permissions);
        }
    }
}

/// `File.Move(overwrite: true)`: rename, falling back to copy and delete across volumes (the
/// backup folder is in `%TEMP%`, usually on another drive than the game).
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    fs::copy(from, to)?;
    fs::remove_file(from)
}

/// Writes the management file atomically.
fn save_management(state_file: &Path, install_dir: &Path, files: &[String]) -> io::Result<()> {
    let state = Management {
        install_directory: install_dir.to_string_lossy().into_owned(),
        files: files.to_vec(),
    };
    let json = serde_json::to_string_pretty(&state).map_err(io::Error::other)?;
    fsutil::atomic_write(state_file, json.as_bytes())
}

fn same_directory(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| {
        fsutil::normalize_lexical(p)
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    key(a) == key(b)
}

pub struct ControlBarPro {
    state_file: PathBuf,
    temp_root: PathBuf,
    download_root: String,
    client: reqwest::Client,
}

impl ControlBarPro {
    /// `state_file` is `%LOCALAPPDATA%\GeneralsOnline\control-bar-pro.json`.
    pub fn new(state_file: PathBuf) -> Result<Self, reqwest::Error> {
        Ok(Self {
            state_file,
            temp_root: std::env::temp_dir(),
            download_root: DOWNLOAD_ROOT.to_owned(),
            client: reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(DOWNLOAD_TIMEOUT)
                .build()?,
        })
    }

    /// Redirects the scratch folder and the download source (tests, never the real ones).
    pub fn with_roots(mut self, temp_root: PathBuf, download_root: String) -> Self {
        self.temp_root = temp_root;
        self.download_root = download_root;
        self
    }

    fn load_management(&self, install_dir: &Path) -> Option<Management> {
        let bytes = fsutil::read_limited(&self.state_file, 1024 * 1024).ok()?;
        let state: Management = serde_json::from_slice(&bytes).ok()?;
        same_directory(Path::new(&state.install_directory), install_dir).then_some(state)
    }

    /// `Inspect`.
    pub fn inspect(&self, install_dir: &Path) -> State {
        let common = install_dir.join(COMMON_FILE).is_file();
        let preset = PRESETS.iter().find(|p| {
            install_dir
                .join(format!("340_ControlBarPro{}ZH.big", p.resolution_suffix))
                .is_file()
        });
        let any = known_file_names()
            .iter()
            .any(|name| install_dir.join(name).is_file());
        State {
            installed: common && preset.is_some(),
            partial: any && (!common || preset.is_none()),
            preset_id: preset.map(|p| p.id),
            managed_by_launcher: self.load_management(install_dir).is_some(),
        }
    }

    /// `InstallAsync`: download, extract, move existing files to a backup, copy the package in,
    /// write the management file; on any failure undo all of it.
    pub async fn install(
        &self,
        install_dir: &Path,
        preset_id: &str,
    ) -> Result<(), ControlBarError> {
        let preset = *find_preset(preset_id).ok_or(ControlBarError::UnknownPreset)?;
        if !install_dir.join("W3DZH.big").is_file() {
            return Err(ControlBarError::InstallationNotFound);
        }
        let known = known_file_names();
        if self.load_management(install_dir).is_none()
            && known.iter().any(|name| install_dir.join(name).is_file())
        {
            return Err(ControlBarError::NotOwned);
        }
        let temp = self.temp_root.join(format!(
            "generalsonline-controlbarpro-{}",
            fsutil::unique_token()
        ));
        fs::create_dir_all(&temp)?;
        let result = self.install_in(install_dir, &preset, &temp).await;
        // Always delete the scratch folder.
        let _ = fs::remove_dir_all(&temp);
        result
    }

    async fn install_in(
        &self,
        install_dir: &Path,
        preset: &Preset,
        temp: &Path,
    ) -> Result<(), ControlBarError> {
        let archive_name = format!("ControlBarProZH_v{VERSION}_{}.zip", preset.id);
        let archive_path = temp.join(&archive_name);
        self.download(
            &format!(
                "{}/{archive_name}",
                self.download_root.trim_end_matches('/')
            ),
            &archive_path,
        )
        .await?;
        let (install_dir, temp, preset) = (install_dir.to_owned(), temp.to_owned(), *preset);
        let state_file = self.state_file.clone();
        tokio::task::spawn_blocking(move || {
            apply(&state_file, &install_dir, &temp, &archive_path, &preset)
        })
        .await
        .map_err(|e| ControlBarError::Io(io::Error::other(e)))?
    }

    async fn download(&self, url: &str, target: &Path) -> Result<(), ControlBarError> {
        let download = |e: reqwest::Error| ControlBarError::Download(e.to_string());
        let mut response = self
            .client
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(download)?;
        let mut file = fs::File::create(target)?;
        let mut total = 0u64;
        while let Some(chunk) = response.chunk().await.map_err(download)? {
            total += chunk.len() as u64;
            if total > MAXIMUM_BYTES {
                return Err(ControlBarError::Download(
                    "the package is larger than expected".into(),
                ));
            }
            file.write_all(&chunk)?;
        }
        file.flush()?;
        Ok(())
    }
}

/// The file-system half of the install, with the C# rollback.
fn apply(
    state_file: &Path,
    install_dir: &Path,
    temp: &Path,
    archive: &Path,
    preset: &Preset,
) -> Result<(), ControlBarError> {
    let expected = package_file_names(preset);
    let expanded = temp.join("package");
    fs::create_dir_all(&expanded)?;
    extract_expected(archive, &expanded, &expected)?;

    let backup_dir = temp.join("backup");
    fs::create_dir_all(&backup_dir)?;
    let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut installed: Vec<PathBuf> = Vec::new();
    let outcome = (|| -> io::Result<()> {
        for name in known_file_names() {
            let path = install_dir.join(&name);
            if !path.is_file() {
                continue;
            }
            clear_readonly(&path);
            let backup = backup_dir.join(&name);
            move_file(&path, &backup)?;
            backups.push((path, backup));
        }
        for name in &expected {
            let destination = install_dir.join(name);
            fs::copy(expanded.join(name), &destination)?;
            installed.push(destination);
        }
        save_management(state_file, install_dir, &expected)
    })();
    if let Err(error) = outcome {
        log::warning(
            "Control Bar Pro",
            &format!("Install failed, rolling back: {error}"),
        );
        for path in &installed {
            if path.is_file() {
                let _ = fs::remove_file(path);
            }
        }
        for (original, backup) in backups.iter().rev() {
            if backup.is_file() {
                let _ = move_file(backup, original);
            }
        }
        return Err(error.into());
    }
    Ok(())
}

impl ControlBarPro {
    /// `RemoveManaged`: deletes only the files in the management file (contained in the game
    /// folder), then the management file. Returns how many files were removed.
    pub fn remove_managed(&self, install_dir: &Path) -> io::Result<usize> {
        let Some(management) = self.load_management(install_dir) else {
            return Ok(0);
        };
        let mut removed = 0;
        for name in &management.files {
            let Ok(path) = fsutil::resolve_below(install_dir, name) else {
                continue;
            };
            if fsutil::ensure_no_reparse_below(install_dir, &path).is_err() || !path.is_file() {
                continue;
            }
            clear_readonly(&path);
            fs::remove_file(&path)?;
            removed += 1;
        }
        let _ = fs::remove_file(&self.state_file);
        Ok(removed)
    }

    /// The files `remove_managed` would delete (contained in the game folder, not through a
    /// link, existing), or `None` when no management file belongs to this folder. The updater
    /// removes them through its rollback journal and then calls `forget`.
    pub fn managed_files(&self, install_dir: &Path) -> Option<Vec<PathBuf>> {
        let management = self.load_management(install_dir)?;
        Some(
            management
                .files
                .iter()
                .filter_map(|name| fsutil::resolve_below(install_dir, name).ok())
                .filter(|path| {
                    fsutil::ensure_no_reparse_below(install_dir, path).is_ok() && path.is_file()
                })
                .collect(),
        )
    }

    /// Deletes the management file (the end of `RemoveManaged`).
    pub fn forget(&self) {
        let _ = fs::remove_file(&self.state_file);
    }

    /// `CleanupManagedInstallation`: best effort, for before an update.
    pub fn cleanup_managed_installation(&self, install_dir: &Path) {
        if let Err(error) = self.remove_managed(install_dir) {
            log::warning(
                "Control Bar Pro",
                &format!("Managed files could not be removed: {error}"),
            );
        }
    }
}

/// `ExtractExpectedFiles`: a flat layout is required; every expected file must be present.
fn extract_expected(
    archive: &Path,
    destination: &Path,
    expected: &[String],
) -> Result<(), ControlBarError> {
    let invalid = |message: String| ControlBarError::InvalidArchive(message);
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?)
        .map_err(|e| invalid(format!("The Control Bar Pro archive is not valid: {e}")))?;
    let mut extracted: HashSet<String> = HashSet::new();
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| invalid(format!("The Control Bar Pro archive is not valid: {e}")))?;
        let full_name = entry.name().map_or_else(
            |_| String::from_utf8_lossy(entry.name_raw()).into_owned(),
            |n| n.into_owned(),
        );
        let file_name = fsutil::file_name_of(&full_name);
        let Some(target_name) = expected
            .iter()
            .find(|name| name.eq_ignore_ascii_case(file_name))
        else {
            continue;
        };
        if full_name != file_name {
            return Err(invalid(
                "The Control Bar Pro archive has an unexpected layout".into(),
            ));
        }
        if entry.size() > MAXIMUM_BYTES {
            return Err(invalid("The Control Bar Pro archive is too large".into()));
        }
        let mut output = fs::File::create(destination.join(target_name))?;
        let copied = io::copy(&mut entry.by_ref().take(MAXIMUM_BYTES + 1), &mut output)?;
        if copied > MAXIMUM_BYTES {
            return Err(invalid("The Control Bar Pro archive is too large".into()));
        }
        extracted.insert(target_name.to_ascii_lowercase());
    }
    let missing: Vec<&str> = expected
        .iter()
        .filter(|name| !extracted.contains(&name.to_ascii_lowercase()))
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(invalid(format!(
            "The Control Bar Pro archive is incomplete: {}",
            missing.join(", ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Reply, Server, zip_bytes};

    struct Env {
        game: tempfile::TempDir,
        scratch: tempfile::TempDir,
        service: ControlBarPro,
        state_file: PathBuf,
    }

    fn env(server: &Server) -> Env {
        let game = tempfile::tempdir().unwrap();
        fs::write(game.path().join("W3DZH.big"), "inert fixture").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let state_file = scratch.path().join("state").join("control-bar-pro.json");
        let temp_root = scratch.path().join("temp");
        fs::create_dir_all(&temp_root).unwrap();
        let service = ControlBarPro::new(state_file.clone())
            .unwrap()
            .with_roots(temp_root, server.url("/cbp/1.2"));
        Env {
            game,
            scratch,
            service,
            state_file,
        }
    }

    fn package(preset: &str, tag: &str) -> Vec<u8> {
        let preset = find_preset(preset).unwrap();
        let names = package_file_names(preset);
        let contents: Vec<Vec<u8>> = names
            .iter()
            .map(|n| format!("{tag}:{n}").into_bytes())
            .collect();
        let entries: Vec<(&str, &[u8])> = names
            .iter()
            .zip(&contents)
            .map(|(n, c)| (n.as_str(), c.as_slice()))
            .collect();
        zip_bytes(&entries)
    }

    fn temp_is_empty(env: &Env) -> bool {
        fs::read_dir(env.scratch.path().join("temp"))
            .unwrap()
            .next()
            .is_none()
    }

    #[test]
    fn recommended_preset_minimises_the_weighted_distance() {
        assert_eq!(recommended_preset(1920, 1080).id, "1920x1080");
        assert_eq!(recommended_preset(1366, 768).id, "1280x720");
        assert_eq!(recommended_preset(2560, 1080).id, "1920x1080");
        assert_eq!(recommended_preset(3440, 1440).id, "2560x1440");
        assert_eq!(recommended_preset(0, 0).id, "1280x720");
        assert_eq!(find_preset("1920X1080").unwrap().asset_suffix, "1080");
        assert_eq!(find_preset("2560x1440").unwrap().asset_suffix, "2160");
        assert!(find_preset("800x600").is_none());
    }

    #[tokio::test]
    async fn inspect_reports_installed_partial_and_external() {
        let server = Server::start().await;
        let env = env(&server);
        let dir = env.game.path();
        let empty = env.service.inspect(dir);
        assert!(!empty.installed && !empty.partial && !empty.externally_managed());
        fs::write(dir.join("340_ControlBarProZH.big"), "x").unwrap();
        let partial = env.service.inspect(dir);
        assert!(!partial.installed && partial.partial && partial.externally_managed());
        fs::write(dir.join("340_ControlBarPro900ZH.big"), "x").unwrap();
        let installed = env.service.inspect(dir);
        assert!(installed.installed && !installed.partial);
        assert_eq!(installed.preset_id, Some("1600x900"));
        assert!(installed.externally_managed(), "no management file");
    }

    #[tokio::test]
    async fn install_places_the_package_and_records_ownership() {
        let server = Server::start().await;
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_1920x1080.zip",
            Reply::ok(package("1920x1080", "new")),
        );
        let env = env(&server);
        env.service
            .install(env.game.path(), "1920x1080")
            .await
            .unwrap();
        for name in package_file_names(find_preset("1920x1080").unwrap()) {
            assert_eq!(
                fs::read_to_string(env.game.path().join(&name)).unwrap(),
                format!("new:{name}")
            );
        }
        let state = env.service.inspect(env.game.path());
        assert!(state.installed && state.managed_by_launcher);
        assert_eq!(state.preset_id, Some("1920x1080"));
        let json = fs::read_to_string(&env.state_file).unwrap();
        assert!(
            json.contains("\"InstallDirectory\"") && json.contains("\"Files\""),
            "{json}"
        );
        assert!(temp_is_empty(&env), "the scratch folder is removed");
    }

    #[tokio::test]
    async fn reinstall_for_another_preset_replaces_the_old_files() {
        let server = Server::start().await;
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_1280x720.zip",
            Reply::ok(package("1280x720", "a")),
        );
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_3840x2160.zip",
            Reply::ok(package("3840x2160", "b")),
        );
        let env = env(&server);
        env.service
            .install(env.game.path(), "1280x720")
            .await
            .unwrap();
        env.service
            .install(env.game.path(), "3840x2160")
            .await
            .unwrap();
        let state = env.service.inspect(env.game.path());
        assert_eq!(state.preset_id, Some("3840x2160"));
        assert!(!env.game.path().join("340_ControlBarPro720ZH.big").exists());
        assert_eq!(
            fs::read_to_string(env.game.path().join(COMMON_FILE)).unwrap(),
            format!("b:{COMMON_FILE}")
        );
    }

    #[tokio::test]
    async fn install_refuses_unowned_files_missing_games_and_unknown_presets() {
        let server = Server::start().await;
        let env = env(&server);
        fs::write(
            env.game.path().join("340_ControlBarProZH.big"),
            "someone else's",
        )
        .unwrap();
        let error = env
            .service
            .install(env.game.path(), "1920x1080")
            .await
            .unwrap_err();
        assert!(matches!(error, ControlBarError::NotOwned), "{error}");
        assert!(
            error
                .to_string()
                .contains("will not overwrite files it does not manage")
        );
        assert_eq!(
            fs::read_to_string(env.game.path().join(COMMON_FILE)).unwrap(),
            "someone else's"
        );
        let other = tempfile::tempdir().unwrap();
        assert!(matches!(
            env.service.install(other.path(), "1920x1080").await,
            Err(ControlBarError::InstallationNotFound)
        ));
        assert!(matches!(
            env.service.install(env.game.path(), "800x600").await,
            Err(ControlBarError::UnknownPreset)
        ));
        assert!(server.requests().is_empty());
    }

    #[tokio::test]
    async fn bad_archives_and_downloads_leave_the_game_untouched() {
        let server = Server::start().await;
        let env = env(&server);
        // 404.
        let error = env
            .service
            .install(env.game.path(), "1920x1080")
            .await
            .unwrap_err();
        assert!(matches!(error, ControlBarError::Download(_)), "{error}");
        // A nested layout.
        let names = package_file_names(find_preset("1920x1080").unwrap());
        let nested: Vec<String> = names.iter().map(|n| format!("pack/{n}")).collect();
        let entries: Vec<(&str, &[u8])> = nested
            .iter()
            .map(|n| (n.as_str(), b"x".as_slice()))
            .collect();
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_1920x1080.zip",
            Reply::ok(zip_bytes(&entries)),
        );
        let error = env
            .service
            .install(env.game.path(), "1920x1080")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("unexpected layout"), "{error}");
        // A missing file.
        let partial: Vec<(&str, &[u8])> = names[..5]
            .iter()
            .map(|n| (n.as_str(), b"x".as_slice()))
            .collect();
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_1920x1080.zip",
            Reply::ok(zip_bytes(&partial)),
        );
        let error = env
            .service
            .install(env.game.path(), "1920x1080")
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("incomplete: 339_ControlBarProHideMailZH.big.BAK"),
            "{error}"
        );
        // Not a zip at all.
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_1920x1080.zip",
            Reply::ok("<html>"),
        );
        assert!(matches!(
            env.service.install(env.game.path(), "1920x1080").await,
            Err(ControlBarError::InvalidArchive(_))
        ));
        let files: Vec<_> = fs::read_dir(env.game.path()).unwrap().collect();
        assert_eq!(files.len(), 1, "only W3DZH.big");
        assert!(!env.state_file.exists());
        assert!(temp_is_empty(&env));
    }

    #[tokio::test]
    async fn a_failed_copy_rolls_back_to_the_previous_install() {
        let server = Server::start().await;
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_1920x1080.zip",
            Reply::ok(package("1920x1080", "new")),
        );
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_1280x720.zip",
            Reply::ok(package("1280x720", "old")),
        );
        let env = env(&server);
        env.service
            .install(env.game.path(), "1280x720")
            .await
            .unwrap();
        let state_before = fs::read_to_string(&env.state_file).unwrap();
        // The last file of the new package cannot be written: a directory is in the way.
        let blocker = env.game.path().join("339_ControlBarProHideMailZH.big.BAK");
        fs::remove_file(&blocker).unwrap();
        fs::create_dir(&blocker).unwrap();
        let error = env
            .service
            .install(env.game.path(), "1920x1080")
            .await
            .unwrap_err();
        assert!(matches!(error, ControlBarError::Io(_)), "{error}");
        // Files copied before the failure are gone, the old ones are back.
        assert!(!env.game.path().join("340_ControlBarPro1080ZH.big").exists());
        for name in [
            "340_ControlBarProZH.big",
            "340_ControlBarPro720ZH.big",
            "340_ControlBarProArt1080ZH.big",
            "340_ControlBarProData1080ZH.big",
            "339_ControlBarProHideIpZH.big.BAK",
        ] {
            assert_eq!(
                fs::read_to_string(env.game.path().join(name)).unwrap(),
                format!("old:{name}"),
                "{name}"
            );
        }
        assert_eq!(fs::read_to_string(&env.state_file).unwrap(), state_before);
        assert!(temp_is_empty(&env));
        assert_eq!(
            env.service.inspect(env.game.path()).preset_id,
            Some("1280x720")
        );
    }

    #[tokio::test]
    async fn remove_deletes_only_listed_contained_files() {
        let server = Server::start().await;
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_1920x1080.zip",
            Reply::ok(package("1920x1080", "x")),
        );
        let env = env(&server);
        env.service
            .install(env.game.path(), "1920x1080")
            .await
            .unwrap();
        fs::write(env.game.path().join("keep.big"), "mine").unwrap();
        // A tampered state file listing an escape and an unrelated file.
        let outside = env.scratch.path().join("outside.txt");
        fs::write(&outside, "outside").unwrap();
        let mut state: serde_json::Value =
            serde_json::from_slice(&fs::read(&env.state_file).unwrap()).unwrap();
        state["Files"]
            .as_array_mut()
            .unwrap()
            .push("..\\..\\outside.txt".into());
        state["Files"]
            .as_array_mut()
            .unwrap()
            .push("keep.big.not-listed".into());
        fs::write(&env.state_file, state.to_string()).unwrap();
        let removed = env.service.remove_managed(env.game.path()).unwrap();
        assert_eq!(removed, 6);
        assert!(env.game.path().join("keep.big").exists());
        assert!(outside.exists());
        assert!(!env.state_file.exists());
        let after = env.service.inspect(env.game.path());
        assert!(!after.installed && !after.partial && !after.managed_by_launcher);
        // Nothing managed any more: a second call is a no-op.
        assert_eq!(env.service.remove_managed(env.game.path()).unwrap(), 0);
    }

    #[tokio::test]
    async fn ownership_is_per_game_folder() {
        let server = Server::start().await;
        server.route(
            "GET /cbp/1.2/ControlBarProZH_v1.2_1920x1080.zip",
            Reply::ok(package("1920x1080", "x")),
        );
        let env = env(&server);
        env.service
            .install(env.game.path(), "1920x1080")
            .await
            .unwrap();
        let other = tempfile::tempdir().unwrap();
        for name in package_file_names(find_preset("1920x1080").unwrap()) {
            fs::write(other.path().join(name), "other").unwrap();
        }
        let state = env.service.inspect(other.path());
        assert!(state.installed && !state.managed_by_launcher && state.externally_managed());
        assert_eq!(env.service.remove_managed(other.path()).unwrap(), 0);
        assert!(other.path().join(COMMON_FILE).exists());
        // A damaged state file means "not ours".
        fs::write(&env.state_file, "{").unwrap();
        assert!(!env.service.inspect(env.game.path()).managed_by_launcher);
    }

    #[test]
    fn known_names_cover_every_preset_and_bak_variant() {
        let names = known_file_names();
        assert!(names.contains(&"340_ControlBarPro2160ZH.big.BAK".to_owned()));
        assert!(names.contains(&"340_ControlBarProData2160ZH.big".to_owned()));
        assert!(names.contains(&"339_ControlBarProHideIpZH.big".to_owned()));
        let unique: HashSet<String> = names.iter().map(|n| n.to_lowercase()).collect();
        assert_eq!(unique.len(), names.len());
    }
}
