//! The legacy player (docs/REPLAYS.md): plays a replay of a legacy Generals Online build, which
//! cannot be rebuilt and has no `-setCwd`, in a sandbox.
//!
//! The build's archive comes from the CDN on demand (`config/legacy-clients.json`, checked by
//! size and SHA-256) and only its client, DLLs, maps and game data are extracted; never its Easy
//! Anti-Cheat files. The 32-bit player (`legacy_player/`, built with Detours by build.rs) starts
//! the client with a hook that moves its working folder to the retail game folder, keeps its own
//! `Maps` and `GeneralsOnlineGameData` folders, and gives it a sandbox Documents folder that holds
//! the replay, the replay's map and the community patch of the replay's data set. The real
//! Documents folder, with the player's login and settings, is never seen by the old client.

use crate::{
    delivery::Bucket,
    fsutil,
    process::{self, LaunchOptions, LaunchPlan},
    replays::LegacyClient,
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

    /// The sandbox Documents folder the client sees.
    pub fn documents(&self) -> PathBuf {
        self.root.join("documents")
    }

    /// The client's user data folder inside the sandbox Documents folder.
    pub fn user_data(&self) -> PathBuf {
        self.documents().join(USER_DATA)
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

/// Whether an archive entry is extracted: the client exe, the DLLs and certificates beside it,
/// and its `Maps` and `GeneralsOnlineGameData` folders. The launcher stub, the Easy Anti-Cheat
/// files, the plugins and the bundled installers stay in the archive.
fn wanted(name: &Path) -> bool {
    let parts: Vec<String> = name
        .components()
        .filter_map(|part| match part {
            Component::Normal(part) => Some(part.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    match parts.as_slice() {
        [file] => {
            file.ends_with(".dll")
                || file == &CLIENT_EXE.to_ascii_lowercase()
                || file == "cacert.pem"
        }
        [folder, _, ..] => folder == "maps" || folder == "generalsonlinegamedata",
        [] => false,
    }
}

fn extract(archive: &Path, into: &Path) -> io::Result<()> {
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?).map_err(io::Error::other)?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(io::Error::other)?;
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        if entry.is_dir() || !wanted(&name) {
            continue;
        }
        let target = into.join(name);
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
/// not there yet. A folder whose exe does not match the catalog is replaced.
pub fn prepare_client(
    client: &LegacyClient,
    folders: &Folders,
    bucket: &dyn Bucket,
) -> io::Result<PathBuf> {
    let folder = folders.client(&client.build);
    let exe = folder.join(CLIENT_EXE);
    if fsutil::sha256_file_hex_upper(&exe).is_ok_and(|hash| same_hash(&hash, &client.exe_sha256)) {
        return Ok(exe);
    }
    crate::log::info(AREA, &format!("Downloading {}", client.archive));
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
    pub replay: &'a Path,
    /// The replay's map, when it is a map of the user data folder.
    pub map: Option<&'a Path>,
    /// The community patch archive of the replay's data set, `None` for retail data.
    pub patch: Option<&'a Path>,
    /// Where the legacy client reads the patch, relative to its user data folder
    /// (`community_patch.file` of the updater settings).
    pub patch_file: &'a str,
}

/// Fills the sandbox user data folder for one replay: its `Replays` and `Maps` hold only the
/// replay and its map, and the patch file is the one of the replay's data set (or none). Returns
/// the replay's file name, which `-replay` takes.
pub fn prepare_documents(folders: &Folders, sandbox: &Sandbox<'_>) -> io::Result<OsString> {
    let data = folders.user_data();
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
    let patch_target = fsutil::resolve_below(&data, sandbox.patch_file)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
    match sandbox.patch {
        Some(patch) => {
            if let Some(parent) = patch_target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(patch, &patch_target)?;
        }
        None => match fs::remove_file(&patch_target) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        },
    }
    Ok(name.to_owned())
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
    options: LaunchOptions,
) -> LaunchPlan {
    let mut args: Vec<OsString> = vec![
        player.join(HOOK_DLL).into(),
        client_exe.into(),
        retail.into(),
        folders.documents().into(),
    ];
    args.extend(process::build_args(
        // No logos or shell map: retail's hook starts the replay from the plain menu, and a
        // legacy client's -replay skips them already.
        &["-replay".into(), replay_name, "-quickstart".into()],
        &options,
    ));
    LaunchPlan {
        exe_name: PLAYER_EXE.to_owned(),
        exe_path: player.join(PLAYER_EXE),
        working_dir: client_exe.parent().unwrap_or(player).to_path_buf(),
        args,
        easy_anticheat: false,
        eac_unavailable: false,
        offline: true,
        windowed: options.windowed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery::DeliveryError;

    #[test]
    fn only_the_client_its_dlls_maps_and_game_data_are_extracted() {
        for name in [
            "GeneralsOnlineZH_60.exe",
            "sentry.dll",
            "cacert.pem",
            "Maps/Tremble v2/Tremble v2.map",
            "GeneralsOnlineGameData/MapCacheGO.ini",
        ] {
            assert!(wanted(Path::new(name)), "{name}");
        }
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
            assert!(!wanted(Path::new(name)), "{name}");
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
            built: crate::replays::legacy_clients()[0].built,
            seen_in_replay: true,
        }
    }

    #[test]
    fn a_build_is_downloaded_checked_and_extracted_once() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::new(dir.path());
        let bytes = archive();
        let exe = prepare_client(&client(&bytes), &folders, &Archive(bytes.clone())).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"MZ client");
        let folder = folders.client("062026");
        assert!(folder.join("Maps/Tremble v2/Tremble v2.map").is_file());
        assert!(!folder.join("EAC_LaunchGeneralsOnline.exe").exists());
        assert_eq!(
            fs::read_dir(folders.clients()).unwrap().count(),
            1,
            "no archive or staging folder is left"
        );
        // A ready build is not downloaded again.
        let broken = Archive(b"not a zip".to_vec());
        assert_eq!(
            prepare_client(&client(&bytes), &folders, &broken).unwrap(),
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
        let error = prepare_client(&client(&bytes), &folders, &Archive(wrong)).unwrap_err();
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
        let file = "GeneralsOnlineGameData/500_900_CommunityPatch_CoreINI.big";
        let sandbox = |patch| Sandbox {
            replay: &replay,
            map: Some(&map),
            patch,
            patch_file: file,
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
