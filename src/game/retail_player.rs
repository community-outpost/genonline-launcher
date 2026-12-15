//! Retail replays (Zero Hour 1.04, Generals 1.08) play in a TheSuperHackers build of the game,
//! through the legacy player and its sandbox.
//!
//! Retail itself has no `-replay`. The VC6 builds of TheSuperHackers do, and they keep the retail
//! game logic and write the retail CD exe CRC, so they play the replays of every retail edition in
//! sync. The `-replay` start does not compare the exe CRC, so Steam and EA App replays play too.
//! A build the player put in the game folder (`generalsv.exe`, `generalszh.exe`) is preferred;
//! else the pinned release of `config/tsh-builds.json` is downloaded once from GitHub and checked
//! by size and SHA-256.

use crate::{
    game::{detect::Game, legacy_player::Folders},
    platform::{fsutil, log},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const AREA: &str = "Retail player";
/// The DLLs of a release that the game loads from its own folder.
const DLLS: [&str; 2] = ["DebugWindow.dll", "ParticleEditor.dll"];

/// A pinned TheSuperHackers release of one game.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct TshBuild {
    pub game: String,
    pub release: String,
    /// The release asset, below `release_base`.
    pub archive: String,
    pub archive_size: u64,
    pub archive_sha256: String,
    pub exe: String,
    pub exe_sha256: String,
}

#[derive(Deserialize)]
struct Catalog {
    release_base: String,
    builds: Vec<TshBuild>,
}

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../config/tsh-builds.json"))
            .expect("config/tsh-builds.json is valid")
    })
}

/// The URL of a release asset.
pub fn archive_url(build: &TshBuild) -> String {
    format!("{}{}", catalog().release_base, build.archive)
}

/// The pinned release of `game`.
pub fn pinned(game: Game) -> Option<&'static TshBuild> {
    catalog()
        .builds
        .iter()
        .find(|build| build.game == game.machine_name())
}

/// The exe name of a TheSuperHackers build of `game`.
pub fn exe_name(game: Game) -> &'static str {
    match game {
        Game::ZeroHour => "generalszh.exe",
        Game::Generals => "generalsv.exe",
    }
}

/// Whether `bytes` are a 32-bit exe linked by VC6, the retail compatible builds, that knows
/// `-replay`. Other builds may compute the game differently and lose sync with retail replays.
pub fn is_retail_compatible_build(bytes: &[u8]) -> bool {
    let header = || -> Option<bool> {
        let pe = u32::from_le_bytes(bytes.get(0x3C..0x40)?.try_into().ok()?) as usize;
        let signature = bytes.get(pe..pe + 4)?;
        let machine = u16::from_le_bytes(bytes.get(pe + 4..pe + 6)?.try_into().ok()?);
        let linker = *bytes.get(pe + 24 + 2)?;
        Some(signature == b"PE\0\0" && machine == 0x14C && linker == 6)
    };
    bytes.starts_with(b"MZ")
        && header().unwrap_or(false)
        && bytes.windows(8).any(|window| window == b"-replay\0")
}

/// The TheSuperHackers build in the retail folder of `game`, when there is a retail compatible one.
pub fn local_exe(game: Game, retail: &Path) -> Option<PathBuf> {
    let exe = retail.join(exe_name(game));
    let bytes = fs::read(&exe).ok()?;
    is_retail_compatible_build(&bytes).then_some(exe)
}

/// What plays a retail replay: the player's own build or the pinned release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetailExe {
    Local(PathBuf),
    Release(&'static TshBuild),
}

impl RetailExe {
    /// The local build when there is one, else the pinned release of `game`.
    pub fn find(game: Game, retail: &Path) -> Option<Self> {
        local_exe(game, retail)
            .map(Self::Local)
            .or_else(|| pinned(game).map(Self::Release))
    }

    /// How the Replays page names it: the exe file, or `TheSuperHackers <release>`.
    pub fn label(&self) -> String {
        match self {
            Self::Local(exe) => exe
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            Self::Release(build) => format!("TheSuperHackers {}", build.release),
        }
    }
}

/// Opens a URL for reading. The tests give a fake one.
pub type Fetch<'a> = &'a dyn Fn(&str) -> io::Result<Box<dyn Read>>;

/// Opens an https URL, following GitHub's redirect to its download host. The pinned size and hash
/// make the host irrelevant to what is accepted.
pub fn http_fetch(url: &str) -> io::Result<Box<dyn Read>> {
    crate::platform::tls::ensure_provider();
    let client = reqwest::blocking::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::limited(5))
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(60))
        .user_agent(concat!("genonline-launcher/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(io::Error::other)?;
    let response = client.get(url).send().map_err(io::Error::other)?;
    if !response.status().is_success() {
        return Err(io::Error::other(format!(
            "{url}: HTTP {}",
            response.status()
        )));
    }
    Ok(Box::new(response))
}

fn mismatch(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{what} does not match config/tsh-builds.json"),
    )
}

/// The exe of the pinned release, downloaded and extracted below the player's folders first when
/// it is not there yet. Only the exe and its DLLs are extracted, and the exe must match its hash.
pub fn prepare_release(
    build: &TshBuild,
    folders: &Folders,
    fetch: Fetch<'_>,
) -> io::Result<PathBuf> {
    let name = format!("tsh-{}@{}", build.game, build.release);
    let folder = folders.client(&name);
    let exe = folder.join(&build.exe);
    if fsutil::sha256_file_hex_upper(&exe)
        .is_ok_and(|hash| hash.eq_ignore_ascii_case(&build.exe_sha256))
    {
        return Ok(exe);
    }
    log::info(AREA, &format!("Downloading {}", archive_url(build)));
    let parent = folder.parent().unwrap_or(&folder).to_path_buf();
    fs::create_dir_all(&parent)?;
    let archive = parent.join(format!("{name}.zip.part"));
    let staging = parent.join(format!("{name}.part"));
    let result = (|| {
        download(build, fetch, &archive)?;
        let _ = fs::remove_dir_all(&staging);
        extract(build, &archive, &staging)
    })();
    let _ = fs::remove_file(&archive);
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    match fs::remove_dir_all(&folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::rename(&staging, &folder)?;
    Ok(exe)
}

fn download(build: &TshBuild, fetch: Fetch<'_>, to: &Path) -> io::Result<()> {
    let mut reader = fetch(&archive_url(build))?.take(build.archive_size + 1);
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
    if size != build.archive_size || !hash.eq_ignore_ascii_case(&build.archive_sha256) {
        return Err(mismatch(&build.archive));
    }
    Ok(())
}

fn extract(build: &TshBuild, archive: &Path, into: &Path) -> io::Result<()> {
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?).map_err(io::Error::other)?;
    fs::create_dir_all(into)?;
    for wanted in DLLS.iter().copied().chain([build.exe.as_str()]) {
        let mut entry = zip.by_name(wanted).map_err(|error| {
            io::Error::new(io::ErrorKind::InvalidData, format!("{wanted}: {error}"))
        })?;
        io::copy(&mut entry, &mut fs::File::create(into.join(wanted))?)?;
    }
    let hash = fsutil::sha256_file_hex_upper(&into.join(&build.exe))?;
    if !hash.eq_ignore_ascii_case(&build.exe_sha256) {
        return Err(mismatch(&build.exe));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal 32-bit PE header with the linker version `linker`.
    fn exe(linker: u8, replay: bool) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x200];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
        bytes[0x84..0x86].copy_from_slice(&0x14Cu16.to_le_bytes());
        bytes[0x80 + 24 + 2] = linker;
        if replay {
            bytes.extend(b"-replay\0");
        }
        bytes
    }

    #[test]
    fn only_a_vc6_build_with_replay_plays_retail_replays() {
        assert!(is_retail_compatible_build(&exe(6, true)));
        assert!(
            !is_retail_compatible_build(&exe(14, true)),
            "a newer compiler"
        );
        assert!(
            !is_retail_compatible_build(&exe(6, false)),
            "retail has no -replay"
        );
        assert!(!is_retail_compatible_build(b"MZ"));
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(local_exe(Game::ZeroHour, dir.path()), None);
        fs::write(dir.path().join("generalszh.exe"), exe(6, true)).unwrap();
        fs::write(dir.path().join("generalsv.exe"), exe(14, true)).unwrap();
        assert_eq!(
            RetailExe::find(Game::ZeroHour, dir.path()),
            Some(RetailExe::Local(dir.path().join("generalszh.exe")))
        );
        assert_eq!(
            RetailExe::find(Game::Generals, dir.path()),
            Some(RetailExe::Release(pinned(Game::Generals).unwrap())),
            "a build that is not retail compatible is passed over"
        );
        assert_eq!(
            RetailExe::Release(pinned(Game::ZeroHour).unwrap()).label(),
            "TheSuperHackers weekly-2026-12-11"
        );
    }

    fn archive(exe: &[u8]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [
            ("generalszh.exe", exe),
            ("DebugWindow.dll", b"dll".as_slice()),
            ("ParticleEditor.dll", b"dll"),
            ("WorldBuilderZH.exe", b"tool"),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn build_of(archive: &[u8], exe: &[u8]) -> TshBuild {
        TshBuild {
            game: "zerohour".into(),
            release: "weekly-test".into(),
            archive: "weekly-test/generalszh.zip".into(),
            archive_size: archive.len() as u64,
            archive_sha256: fsutil::sha256_hex_upper(archive),
            exe: "generalszh.exe".into(),
            exe_sha256: fsutil::sha256_hex_upper(exe),
        }
    }

    #[test]
    fn the_release_is_downloaded_once_checked_and_only_the_game_is_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::new(dir.path());
        let game = exe(6, true);
        let zip = archive(&game);
        let build = build_of(&zip, &game);
        let calls = std::cell::Cell::new(0);
        let fetch = |url: &str| -> io::Result<Box<dyn Read>> {
            assert!(url.ends_with("weekly-test/generalszh.zip"));
            calls.set(calls.get() + 1);
            Ok(Box::new(io::Cursor::new(zip.clone())))
        };
        let exe_path = prepare_release(&build, &folders, &fetch).unwrap();
        assert_eq!(fs::read(&exe_path).unwrap(), game);
        let folder = exe_path.parent().unwrap();
        let mut files: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(
            files,
            ["DebugWindow.dll", "ParticleEditor.dll", "generalszh.exe"]
        );
        prepare_release(&build, &folders, &fetch).unwrap();
        assert_eq!(calls.get(), 1, "a release in place is not downloaded again");
    }

    #[test]
    fn an_archive_or_exe_that_does_not_match_is_refused_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders::new(dir.path());
        let game = exe(6, true);
        let zip = archive(&game);
        let fetch =
            |_: &str| -> io::Result<Box<dyn Read>> { Ok(Box::new(io::Cursor::new(zip.clone()))) };
        let mut wrong_archive = build_of(&zip, &game);
        wrong_archive.archive_sha256 = "0".repeat(64);
        let mut wrong_exe = build_of(&zip, &game);
        wrong_exe.exe_sha256 = "0".repeat(64);
        for build in [wrong_archive, wrong_exe] {
            let error = prepare_release(&build, &folders, &fetch).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            let left = fs::read_dir(folders.client("x").parent().unwrap())
                .map(|entries| entries.count())
                .unwrap_or(0);
            assert_eq!(left, 0, "no part file or folder stays");
        }
    }

    #[test]
    fn the_pinned_releases_are_the_vc6_builds_of_both_games() {
        for game in [Game::ZeroHour, Game::Generals] {
            let build = pinned(game).unwrap();
            assert_eq!(build.exe, exe_name(game));
            assert!(archive_url(build).starts_with(
                "https://github.com/TheSuperHackers/GeneralsGameCode/releases/download/"
            ));
            assert!(fsutil::is_hex(&build.archive_sha256, 64));
            assert!(fsutil::is_hex(&build.exe_sha256, 64));
        }
    }
}
