//! The legacy player (docs/REPLAYS.md) plays a replay of a legacy Generals Online build, which
//! cannot be rebuilt and has no `-setCwd`, in a sandbox.
//!
//! The build's archive comes from the CDN on demand (`config/legacy-clients.json`, checked by
//! size and SHA-256) and only its client, DLLs, maps and game data are extracted, never its Easy
//! Anti-Cheat files; the community patch it ships goes aside to `bundled`. The 32-bit player
//! (`legacy_player/`, built with Detours by build.rs) starts the client with a hook that moves its
//! working folder to the retail game folder, keeps its own `Maps` and `GeneralsOnlineGameData`
//! folders, and gives it a sandbox Documents folder that holds the replay, the replay's map, the
//! community patch of the replay's data set and a `settings.json` the launcher writes. The real
//! Documents folder, with the player's login, is never seen by the old client: the launcher only
//! reads the display settings of its `settings.json`.

use crate::{
    content::replays::LegacyClient,
    delivery::Bucket,
    game::{
        detect::Game,
        launch::{self, LaunchOptions, LaunchPlan},
    },
    platform::{fsutil, log},
    settings::json::GameSettingsFile,
};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

pub const AREA: &str = "Legacy player";
/// The client exe of a legacy archive, the file `exe_sha256` names.
pub const CLIENT_EXE: &str = "GeneralsOnlineZH_60.exe";
pub const PLAYER_EXE: &str = "legacy_player.exe";
pub const HOOK_DLL: &str = "legacy_hook.dll";
/// The Zero Hour user data folder inside the sandbox Documents folder.
const USER_DATA: &str = "Command and Conquer Generals Zero Hour Data";
/// The Generals user data folder inside the sandbox Documents folder, for its retail replays.
const GENERALS_USER_DATA: &str = "Command and Conquer Generals Data";
/// The client's settings, relative to a user data folder. Its `credentials.json` beside it is
/// never read.
const SETTINGS: &str = r"GeneralsOnlineData\settings.json";
/// Where a client folder keeps the archives its build ships in `GeneralsOnlineGameData`, out of
/// the client's sight.
const BUNDLED: &str = "bundled";

type Files = [(&'static str, &'static [u8]); 2];

#[cfg(legacy_player)]
const FILES: Option<Files> = Some([
    (
        PLAYER_EXE,
        include_bytes!(concat!(env!("OUT_DIR"), "/legacy_player.exe")),
    ),
    (
        HOOK_DLL,
        include_bytes!(concat!(env!("OUT_DIR"), "/legacy_hook.dll")),
    ),
]);
#[cfg(not(legacy_player))]
const FILES: Option<Files> = None;

/// Whether this launcher build carries the player (build.rs leaves it out without the MSVC tools).
pub fn available() -> bool {
    FILES.is_some()
}

/// The folders of the legacy player below the launcher's data root.
#[derive(Clone, Debug)]
pub struct Folders {
    root: PathBuf,
}

impl Folders {
    pub fn new(local_root: &Path) -> Self {
        Self {
            root: local_root.join("legacy"),
        }
    }

    pub fn player(&self) -> PathBuf {
        self.root.join("player")
    }

    fn clients(&self) -> PathBuf {
        self.root.join("clients")
    }

    pub fn client(&self, build: &str) -> PathBuf {
        self.clients().join(build)
    }

    /// The community patch `build` ships, set aside at extraction, named like `patch_file`.
    pub fn bundled_patch(&self, build: &str, patch_file: &str) -> PathBuf {
        let name = Path::new(patch_file).file_name().unwrap_or_default();
        self.client(build).join(BUNDLED).join(name)
    }

    /// The sandbox Documents folder the client sees.
    pub fn documents(&self) -> PathBuf {
        self.root.join("documents")
    }

    /// The client's user data folder inside the sandbox Documents folder.
    pub fn user_data(&self) -> PathBuf {
        self.documents().join(USER_DATA)
    }

    /// The user data folder of `game` inside the sandbox Documents folder.
    pub fn user_data_of(&self, game: Game) -> PathBuf {
        match game {
            Game::ZeroHour => self.user_data(),
            Game::Generals => self.documents().join(GENERALS_USER_DATA),
        }
    }
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "This launcher build cannot play legacy replays",
    )
}

/// Writes the player and its hook to the player folder when they are missing or differ, and
/// returns that folder.
pub fn install_player(folders: &Folders) -> io::Result<PathBuf> {
    let files = FILES.ok_or_else(unavailable)?;
    let folder = folders.player();
    fs::create_dir_all(&folder)?;
    for (name, bytes) in files {
        let path = folder.join(name);
        if fs::read(&path).ok().as_deref() != Some(bytes) {
            fsutil::atomic_write(&path, bytes)?;
        }
    }
    Ok(folder)
}

fn same_hash(actual: &str, expected: &str) -> bool {
    actual.eq_ignore_ascii_case(expected)
}

/// Where an archive entry is extracted, relative to the client folder, or `None` when it stays
/// in the archive: the client exe, the DLLs and certificates beside it, and its `Maps` and
/// `GeneralsOnlineGameData` folders, except that the archives of `GeneralsOnlineGameData` (the
/// community patch the build ships) go to `bundled`, so only the patch of the replay's data set
/// is ever where the client loads one. The launcher stub, the Easy Anti-Cheat files, the plugins
/// and the bundled installers stay in the archive.
fn target_of(name: &Path) -> Option<PathBuf> {
    let parts: Vec<String> = name
        .components()
        .filter_map(|part| match part {
            Component::Normal(part) => Some(part.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    let wanted = match parts.as_slice() {
        [folder, file] if folder == "generalsonlinegamedata" && file.ends_with(".big") => {
            return Some(Path::new(BUNDLED).join(name.file_name()?));
        }
        [file] => {
            file.ends_with(".dll")
                || file == &CLIENT_EXE.to_ascii_lowercase()
                || file == "cacert.pem"
        }
        [folder, _, ..] => folder == "maps" || folder == "generalsonlinegamedata",
        [] => false,
    };
    wanted.then(|| name.to_path_buf())
}

fn extract(archive: &Path, into: &Path) -> io::Result<()> {
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?).map_err(io::Error::other)?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(io::Error::other)?;
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        let Some(target) = target_of(&name).filter(|_| !entry.is_dir()) else {
            continue;
        };
        let target = into.join(target);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        io::copy(&mut entry, &mut fs::File::create(&target)?)?;
    }
    Ok(())
}

/// Downloads `client`'s archive from `bucket` to `to` and checks its size and SHA-256.
fn download(client: &LegacyClient, bucket: &dyn Bucket, to: &Path) -> io::Result<()> {
    let mut reader = bucket
        .open(&client.archive)
        .map_err(|error| io::Error::other(error.to_string()))?
        .take(client.archive_size + 1);
    let mut file = fs::File::create(to)?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read])?;
        size += read as u64;
    }
    file.sync_all()?;
    let hash = fsutil::hex_upper(&hasher.finalize());
    if size != client.archive_size || !same_hash(&hash, &client.archive_sha256) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} does not match the catalog", client.archive),
        ));
    }
    Ok(())
}

/// The client exe of a legacy build, downloaded from `bucket` and extracted first when it is
/// not there yet. A folder whose exe does not match the catalog, or that lacks the patch its
/// build ships, is replaced.
pub fn prepare_client(
    client: &LegacyClient,
    folders: &Folders,
    bucket: &dyn Bucket,
    patch_file: &str,
) -> io::Result<PathBuf> {
    let folder = folders.client(&client.build);
    let exe = folder.join(CLIENT_EXE);
    if fsutil::sha256_file_hex_upper(&exe).is_ok_and(|hash| same_hash(&hash, &client.exe_sha256))
        && (client.bundled_patch_ini_crc.is_none()
            || folders.bundled_patch(&client.build, patch_file).is_file())
    {
        return Ok(exe);
    }
    log::info(AREA, &format!("Downloading {}", client.archive));
    fs::create_dir_all(folders.clients())?;
    let archive = folders.clients().join(format!("{}.zip.part", client.build));
    let staging = folders.clients().join(format!("{}.part", client.build));
    let result = download(client, bucket, &archive).and_then(|()| {
        let _ = fs::remove_dir_all(&staging);
        extract(&archive, &staging)
    });
    let _ = fs::remove_file(&archive);
    result?;
    let extracted = fsutil::sha256_file_hex_upper(&staging.join(CLIENT_EXE))?;
    if !same_hash(&extracted, &client.exe_sha256) {
        let _ = fs::remove_dir_all(&staging);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{CLIENT_EXE} of {} does not match the catalog",
                client.build
            ),
        ));
    }
    match fs::remove_dir_all(&folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::rename(&staging, &folder)?;
    Ok(exe)
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn remove_folder(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// What the sandbox Documents folder holds for one replay.
pub struct Sandbox<'a> {
    /// The game whose user data folder the replay goes into.
    pub game: Game,
    pub replay: &'a Path,
    /// The replay's map, when it is a map of the user data folder.
    pub map: Option<&'a Path>,
    /// The community patch archive the replay plays with, `None` for the retail data.
    pub patch: Option<&'a Path>,
    /// Where the legacy client reads the patch, relative to its user data folder
    /// (`community_patch.file` of the updater settings). Empty for a TheSuperHackers build.
    pub patch_file: &'a str,
    /// The player's real user data folder, of which only the display settings of
    /// `GeneralsOnlineData\settings.json` are read.
    pub real_user_data: &'a Path,
    /// The new client's `settings.client.json`, whose camera, frame rate and chat settings are the
    /// player's current ones.
    pub client_settings: Option<&'a Path>,
}

/// The `settings.json` of the sandbox: the camera, render and interface settings of the player's
/// own file (when it reads), the community patch on exactly when the replay has one, no
/// anti-cheat and the default network settings.
fn sandbox_settings(real_user_data: &Path, patch: bool) -> GameSettingsFile {
    let mut settings = GameSettingsFile::default();
    if let Ok(Some(real)) = GameSettingsFile::try_load(&real_user_data.join(SETTINGS)) {
        settings.camera = real.camera;
        settings.render = real.render;
        if let Some(ui) = real.extra.get("ui") {
            settings.extra.insert("ui".to_owned(), ui.clone());
        }
    }
    settings.data_packs.use_community_data_patch = patch;
    settings.plugins.anticheat = String::new();
    settings
}

/// Puts `patch` at `target`, or removes what is there when there is none.
fn place_patch(patch: Option<&Path>, target: &Path) -> io::Result<()> {
    match patch {
        Some(patch) => {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(patch, target).map(|_| ())
        }
        None => match fs::remove_file(target) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        },
    }
}

/// Fills the sandbox user data folder for one replay: its `Replays` and `Maps` hold only the
/// replay and its map, its `settings.json` turns the community patch on exactly when there is
/// one, and the patch file is the one the replay plays with (or none). The client loads the patch
/// from there (its log names the sandbox file); the one its build ships stays in `bundled`.
/// Returns the replay's file name, which `-replay` takes.
pub fn prepare_documents(folders: &Folders, sandbox: &Sandbox<'_>) -> io::Result<OsString> {
    let data = folders.user_data_of(sandbox.game);
    let replays = data.join("Replays");
    remove_folder(&replays)?;
    remove_folder(&data.join("Maps"))?;
    fs::create_dir_all(&replays)?;
    let name = sandbox
        .replay
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "The replay has no name"))?;
    fs::copy(sandbox.replay, replays.join(name))?;
    if let Some(map) = sandbox.map
        && let Some(map_name) = map.file_name()
    {
        copy_folder(map, &data.join("Maps").join(map_name))?;
    }
    // A TheSuperHackers build reads no Generals Online patch file: it takes its patch as -mod.
    if !sandbox.patch_file.is_empty() {
        let target = fsutil::resolve_below(&data, sandbox.patch_file)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
        place_patch(sandbox.patch, &target)?;
    }
    let settings = data.join(SETTINGS);
    if let Some(parent) = settings.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut legacy: serde_json::Value = serde_json::from_str(
        &sandbox_settings(sandbox.real_user_data, sandbox.patch.is_some()).to_pretty_json(),
    )
    .map_err(io::Error::other)?;
    if let Some(client) = sandbox
        .client_settings
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    {
        take_client_settings(&mut legacy, &client);
    }
    let text = serde_json::to_string_pretty(&legacy).map_err(io::Error::other)?;
    fsutil::atomic_write(&settings, text.as_bytes())?;
    copy_options(sandbox.real_user_data, &data)?;
    Ok(name.to_owned())
}

/// The settings of the new client that an old client reads under the same names.
const CLIENT_SETTINGS: [&[&str]; 4] = [
    &["camera", "min_height"],
    &["camera", "max_height_only_when_lobby_host"],
    &["render", "limit_framerate"],
    &["chat", "duration_seconds_until_fade_out"],
];

/// Puts the player's current values of [`CLIENT_SETTINGS`] into an old client's settings.
fn take_client_settings(legacy: &mut serde_json::Value, client: &serde_json::Value) {
    for keys in CLIENT_SETTINGS {
        let Some(value) = keys.iter().try_fold(client, |node, key| node.get(key)) else {
            continue;
        };
        let (last, parents) = keys.split_last().expect("a key path is never empty");
        let mut node = &mut *legacy;
        for key in parents {
            if !node.get(key).is_some_and(serde_json::Value::is_object) {
                node[*key] = serde_json::json!({});
            }
            node = &mut node[*key];
        }
        node[*last] = value.clone();
    }
}

/// The game options files a replay client may read: `Options.ini` for a first instance, and
/// `Options_InstanceNN.ini` for later ones, which every `-replay` start is, since it skips the
/// first instance so the player's own game can run beside it.
const OPTIONS_FILES: std::ops::RangeInclusive<u32> = 1..=16;

fn options_file(instance: u32) -> String {
    if instance == 1 {
        "Options.ini".to_owned()
    } else {
        format!("Options_Instance{instance:02}.ini")
    }
}

/// Gives the sandbox the player's own game options (resolution, graphics, volumes, scrolling):
/// their `Options.ini`, read only, under the name of every instance. Without one the client uses
/// its defaults, so no options of an earlier replay stay.
fn copy_options(real_user_data: &Path, data: &Path) -> io::Result<()> {
    let options = fs::read(real_user_data.join("Options.ini")).ok();
    for instance in OPTIONS_FILES {
        let target = data.join(options_file(instance));
        match &options {
            Some(options) => fsutil::atomic_write(&target, options)?,
            None => match fs::remove_file(&target) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            },
        }
    }
    Ok(())
}

/// The start of a legacy client through the player: the hook, the client, the retail folder and
/// the sandbox Documents folder, then `-replay <name>` and the player's window options. Offline,
/// without Easy Anti-Cheat.
pub fn plan(
    player: &Path,
    client_exe: &Path,
    retail: &Path,
    folders: &Folders,
    replay_name: OsString,
    extra: &[OsString],
    options: LaunchOptions,
) -> LaunchPlan {
    let mut args: Vec<OsString> = vec![
        player.join(HOOK_DLL).into(),
        client_exe.into(),
        retail.into(),
        folders.documents().into(),
    ];
    // A legacy client's -replay skips the logos and the shell map already; -quickstart skips
    // the window animations too.
    let mut start: Vec<OsString> = vec!["-replay".into(), replay_name, "-quickstart".into()];
    start.extend(extra.iter().cloned());
    args.extend(launch::build_args(&start, &options));
    LaunchPlan {
        exe_name: PLAYER_EXE.to_owned(),
        exe_path: player.join(PLAYER_EXE),
        working_dir: client_exe.parent().unwrap_or(player).to_path_buf(),
        args,
        easy_anticheat: false,
        eac_unavailable: false,
        offline: true,
        windowed: options.windowed,
        relaunch: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery::DeliveryError;

    const PATCH_FILE: &str = "GeneralsOnlineGameData/500_900_CommunityPatch_CoreINI.big";

    #[test]
    fn only_the_client_its_dlls_maps_and_game_data_are_extracted() {
        for name in [
            "GeneralsOnlineZH_60.exe",
            "sentry.dll",
            "cacert.pem",
            "Maps/Tremble v2/Tremble v2.map",
            "GeneralsOnlineGameData/MapCacheGO.ini",
        ] {
            assert_eq!(target_of(Path::new(name)).as_deref(), Some(Path::new(name)));
        }
        // The patch the build ships goes aside, out of the client's sight.
        assert_eq!(
            target_of(Path::new(PATCH_FILE)).as_deref(),
            Some(Path::new(r"bundled\500_900_CommunityPatch_CoreINI.big"))
        );
        for name in [
            "GeneralsOnlineZH.exe",
            "EAC_LaunchGeneralsOnline.exe",
            "EasyAntiCheat_EOS_Setup.exe",
            "EasyAntiCheat/Settings.json",
            "plugins/easyanticheat/easyanticheat.dll",
            "crashpad_handler.exe",
            "VC_redist.x86.exe",
            "Maps",
        ] {
            assert_eq!(target_of(Path::new(name)), None, "{name}");
        }
    }

    struct Archive(Vec<u8>);

    impl Bucket for Archive {
        fn open(&self, _key: &str) -> Result<Box<dyn Read>, DeliveryError> {
            Ok(Box::new(io::Cursor::new(self.0.clone())))
        }
    }

    fn archive() -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [
            ("GeneralsOnlineZH_60.exe", &b"MZ client"[..]),
            ("EAC_LaunchGeneralsOnline.exe", b"MZ protected"),
            ("Maps/Tremble v2/Tremble v2.map", b"map"),
            (PATCH_FILE, b"BIGF bundled"),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn client(archive: &[u8]) -> LegacyClient {
        LegacyClient {
            build: "062026".into(),
            archive: "GeneralsOnline_portable_062026.zip".into(),
            archive_sha256: fsutil::sha256_hex_upper(archive).to_ascii_lowercase(),
            archive_size: archive.len() as u64,
            exe_sha256: fsutil::sha256_hex_upper(b"MZ client"),
            exe_crc: 0x48D6_7663,
            bundled_patch_ini_crc: Some(0x81FB_5632),
            runtime: None,
            built: crate::content::replays::legacy_clients()[0].built,
            seen_in_replay: true,
        }
    }

    #[test]
    fn a_build_is_downloaded_checked_and_extracted_once() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::new(dir.path());
        let bytes = archive();
        let exe = prepare_client(
            &client(&bytes),
            &folders,
            &Archive(bytes.clone()),
            PATCH_FILE,
        )
        .unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"MZ client");
        let folder = folders.client("062026");
        assert!(folder.join("Maps/Tremble v2/Tremble v2.map").is_file());
        assert_eq!(
            fs::read(folders.bundled_patch("062026", PATCH_FILE)).unwrap(),
            b"BIGF bundled"
        );
        assert!(!folder.join(PATCH_FILE).exists());
        assert!(!folder.join("EAC_LaunchGeneralsOnline.exe").exists());
        assert_eq!(
            fs::read_dir(folders.clients()).unwrap().count(),
            1,
            "no archive or staging folder is left"
        );
        // A ready build is not downloaded again.
        let broken = Archive(b"not a zip".to_vec());
        assert_eq!(
            prepare_client(&client(&bytes), &folders, &broken, PATCH_FILE).unwrap(),
            exe
        );
    }

    #[test]
    fn an_archive_that_does_not_match_the_catalog_is_refused_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::new(dir.path());
        let bytes = archive();
        let mut wrong = bytes.clone();
        wrong[10] ^= 1;
        let error =
            prepare_client(&client(&bytes), &folders, &Archive(wrong), PATCH_FILE).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_dir(folders.clients()).unwrap().count(), 0);
    }

    #[test]
    fn the_sandbox_holds_the_replay_its_map_and_the_patch_of_its_data_set() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::new(&dir.path().join("local"));
        let replay = dir.path().join("Last Replay.rep");
        fs::write(&replay, b"GENREP").unwrap();
        let map = dir.path().join("Tansooo");
        fs::create_dir_all(&map).unwrap();
        fs::write(map.join("Tansooo.map"), b"map").unwrap();
        let patch = dir.path().join("community_patch.gpk");
        fs::write(&patch, b"BIGF").unwrap();
        let file = PATCH_FILE;
        let real = dir.path().join("real");
        let sandbox = |patch| Sandbox {
            game: Game::ZeroHour,
            replay: &replay,
            map: Some(&map),
            patch,
            patch_file: file,
            real_user_data: &real,
            client_settings: None,
        };
        let name = prepare_documents(&folders, &sandbox(Some(&patch))).unwrap();
        assert_eq!(name, "Last Replay.rep");
        let data = folders.user_data();
        assert!(data.join("Replays/Last Replay.rep").is_file());
        assert!(data.join("Maps/Tansooo/Tansooo.map").is_file());
        assert_eq!(fs::read(data.join(file)).unwrap(), b"BIGF");
        // The next replay finds only its own files: retail data has no patch.
        fs::write(data.join("Replays/Old.rep"), b"GENREP").unwrap();
        prepare_documents(
            &folders,
            &Sandbox {
                map: None,
                ..sandbox(None)
            },
        )
        .unwrap();
        assert_eq!(fs::read_dir(data.join("Replays")).unwrap().count(), 1);
        assert!(!data.join("Maps").exists());
        assert!(!data.join(file).exists());
    }

    fn settings_of(folders: &Folders) -> GameSettingsFile {
        GameSettingsFile::try_load(&folders.user_data().join(SETTINGS))
            .unwrap()
            .unwrap()
    }

    #[test]
    fn the_sandbox_settings_turn_the_patch_on_only_with_one_and_keep_the_display() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::new(&dir.path().join("local"));
        let replay = dir.path().join("Last Replay.rep");
        fs::write(&replay, b"GENREP").unwrap();
        let patch = dir.path().join("community_patch.gpk");
        fs::write(&patch, b"BIGF").unwrap();
        let real = dir.path().join("real");
        let real_settings = real.join(SETTINGS);
        let credentials = real.join(r"GeneralsOnlineData\credentials.json");
        fs::create_dir_all(real_settings.parent().unwrap()).unwrap();
        let settings_text = r#"{"camera":{"min_height":150},"render":{"fps_limit":144},
            "ui":{"interface_width":"21:9"},"data_packs":{"use_community_data_patch":false},
            "plugins":{"anticheat":"easyanticheat"},
            "network":{"use_alternative_endpoint":true}}"#;
        fs::write(&real_settings, settings_text).unwrap();
        fs::write(&credentials, b"secret").unwrap();
        let sandbox = |patch| Sandbox {
            game: Game::ZeroHour,
            replay: &replay,
            map: None,
            patch,
            patch_file: PATCH_FILE,
            real_user_data: &real,
            client_settings: None,
        };

        prepare_documents(&folders, &sandbox(Some(&patch))).unwrap();
        let settings = settings_of(&folders);
        assert!(settings.data_packs.use_community_data_patch);
        assert_eq!(settings.camera.min_height, 150.0);
        assert_eq!(settings.render.fps_limit, Some(144));
        assert_eq!(settings.extra["ui"]["interface_width"], "21:9");
        assert_eq!(settings.plugins.anticheat, "");
        assert!(!settings.network.use_alternative_endpoint);

        prepare_documents(&folders, &sandbox(None)).unwrap();
        assert!(!settings_of(&folders).data_packs.use_community_data_patch);

        // The login never reaches the sandbox, and the real folder is as it was.
        let copied: Vec<_> = walk(&folders.documents());
        assert!(
            copied
                .iter()
                .all(|path| !path.ends_with("credentials.json")),
            "{copied:?}"
        );
        assert_eq!(fs::read_to_string(&real_settings).unwrap(), settings_text);
        assert_eq!(fs::read(&credentials).unwrap(), b"secret");
        assert_eq!(walk(&real).len(), 2);

        // A missing or broken real file gives the defaults.
        fs::write(&real_settings, b"{not json").unwrap();
        prepare_documents(&folders, &sandbox(None)).unwrap();
        assert_eq!(settings_of(&folders).camera.min_height, 100.0);
    }

    fn walk(folder: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in fs::read_dir(folder).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                files.extend(walk(&entry.path()));
            } else {
                files.push(entry.path());
            }
        }
        files
    }

    #[cfg(windows)]
    #[test]
    fn the_player_starts_the_client_with_the_hook_retail_and_sandbox() {
        let folders = Folders::new(Path::new(r"C:\data"));
        let plan = plan(
            &folders.player(),
            &folders.client("062026").join(CLIENT_EXE),
            Path::new(r"D:\Games\ZH"),
            &folders,
            "Last Replay.rep".into(),
            &[],
            LaunchOptions {
                windowed: true,
                width: 1280,
                height: 720,
            },
        );
        assert_eq!(
            plan.exe_path,
            Path::new(r"C:\data\legacy\player\legacy_player.exe")
        );
        assert_eq!(
            plan.working_dir,
            Path::new(r"C:\data\legacy\clients\062026")
        );
        assert!(!plan.easy_anticheat && plan.offline);
        let args: Vec<_> = plan.args.iter().map(|a| a.to_string_lossy()).collect();
        assert_eq!(
            args,
            [
                r"C:\data\legacy\player\legacy_hook.dll",
                r"C:\data\legacy\clients\062026\GeneralsOnlineZH_60.exe",
                r"D:\Games\ZH",
                r"C:\data\legacy\documents",
                "-replay",
                "Last Replay.rep",
                "-quickstart",
                "-win",
                "-xres",
                "1280",
                "-yres",
                "720"
            ]
        );
    }
}
