//! Installs the community patch as a data pack of the new client: the verified patch
//! file of Documents, or the release of the signed pack feed, becomes
//! `<game folder>\versions\community_patch@<version>\community_patch.gpk`. A file whose hash is
//! not a known version is never installed.

use crate::{
    delivery::{
        Bucket, ContentKeys, DeliveryError,
        packs::{self, PackKind},
    },
    game::version,
    settings::json::Channel,
    updater::Cancel,
};
use crate::{
    game::datapacks::{self, COMMUNITY_PATCH, PackName},
    game::detect::Game,
    platform::fsutil,
    platform::log,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const AREA: &str = "Community patch";
const MAXIMUM_PATCH_BYTES: u64 = 128 * 1024 * 1024;

/// `known` maps an upper-case SHA-256 to a version.
pub struct Request {
    pub game: Game,
    pub enabled: bool,
    pub game_folder: PathBuf,
    pub documents_file: PathBuf,
    pub known: BTreeMap<String, String>,
    /// The release the channel's pack feed installed last, from [`channel_release`].
    pub channel_release: Option<String>,
}

/// `community-patch-channels.json` next to the hash cache, `{ "live": "1.0.1", "test": "1.0.2" }`:
/// the release each channel's pack feed installed last, so each channel loads its own.
fn channel_record(cache: &Path) -> PathBuf {
    cache.with_file_name("community-patch-channels.json")
}

fn channel_key(channel: Channel) -> &'static str {
    match channel {
        Channel::Live => "live",
        Channel::Test => "test",
    }
}

/// `community-patch-picks.json` next to the hash cache, `{ "test": "1.0.0" }`: the release a
/// player picked for a channel in place of the one its feed installed.
fn pick_record(cache: &Path) -> PathBuf {
    cache.with_file_name("community-patch-picks.json")
}

fn read_record(path: &Path) -> BTreeMap<String, String> {
    crate::platform::state_file::read(path, 64 * 1024)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn read_channels(cache: &Path) -> BTreeMap<String, String> {
    read_record(&channel_record(cache))
}

/// The release the pack feed of `channel` installed last.
pub fn channel_release(cache: &Path, channel: Channel) -> Option<String> {
    read_channels(cache).remove(channel_key(channel))
}

/// The release a player picked for `channel`, if any.
pub fn picked_release(cache: &Path, channel: Channel) -> Option<String> {
    read_record(&pick_record(cache)).remove(channel_key(channel))
}

/// The release `channel` loads: the player's pick, else the one its feed installed last.
pub fn recorded_release(cache: &Path, channel: Channel) -> Option<String> {
    picked_release(cache, channel).or_else(|| channel_release(cache, channel))
}

/// Picks `release` for `channel`, or goes back to the feed's release with `None`.
pub fn pick_release(cache: &Path, channel: Channel, release: Option<&str>) -> std::io::Result<()> {
    let mut all = read_record(&pick_record(cache));
    match release {
        Some(release) => all.insert(channel_key(channel).to_owned(), release.to_owned()),
        None => all.remove(channel_key(channel)),
    };
    let json = serde_json::to_vec_pretty(&all).map_err(std::io::Error::other)?;
    crate::platform::state_file::write(&pick_record(cache), &json)
}

/// Every release a channel loads, by its feed or by a pick, so a launch of one channel never
/// deletes the release of the other.
pub fn kept_releases(cache: &Path) -> Vec<PackName> {
    let mut versions: Vec<String> = read_channels(cache)
        .into_values()
        .chain(read_record(&pick_record(cache)).into_values())
        .collect();
    versions.sort();
    versions.dedup();
    versions
        .into_iter()
        .map(|version| PackName {
            name: COMMUNITY_PATCH.to_owned(),
            version,
        })
        .collect()
}

fn remember_channel_release(cache: &Path, channel: Channel, release: &str) {
    let mut all = read_channels(cache);
    all.insert(channel_key(channel).to_owned(), release.to_owned());
    let written = serde_json::to_vec_pretty(&all)
        .map_err(std::io::Error::other)
        .and_then(|json| crate::platform::state_file::write(&channel_record(cache), &json));
    if let Err(error) = written {
        log::warning(
            AREA,
            &format!("Could not save the channel's release: {error}"),
        );
    }
}

fn newest_known(known: &BTreeMap<String, String>) -> Option<&String> {
    known.values().max_by(|a, b| datapacks::cmp_versions(a, b))
}

fn pack_of(version: &str) -> PackName {
    PackName {
        name: COMMUNITY_PATCH.to_owned(),
        version: version.to_owned(),
    }
}

/// True when the pack folder of `version` holds an archive that hashes to that version.
fn installed(request: &Request, version: &str) -> bool {
    let archive = datapacks::pack_archive(&request.game_folder, &pack_of(version));
    fsutil::sha256_file_hex_upper(&archive)
        .is_ok_and(|hash| request.known.get(&hash).is_some_and(|v| v == version))
}

fn write(request: &Request, version: &str, bytes: &[u8], from: &str) -> Option<String> {
    let pack = pack_of(version);
    if datapacks::parse_folder_name(&pack.folder_name()).is_none() {
        log::warning(AREA, "The patch version is not usable as a folder name");
        return None;
    }
    let target = datapacks::pack_archive(&request.game_folder, &pack);
    if let Err(error) = fsutil::atomic_write(&target, bytes) {
        log::warning(AREA, &format!("Could not install the patch: {error}"));
        return None;
    }
    log::info(
        AREA,
        &format!("Installed the patch {version} as a data pack from {from}"),
    );
    Some(version.to_owned())
}

enum Local {
    /// Nothing more to do: installed now, already there, or not applicable.
    Done(Option<String>),
    /// No usable Documents file, so a download may follow.
    Missing,
}

fn from_documents(request: &Request) -> Local {
    if request.game != Game::ZeroHour || !request.enabled {
        return Local::Done(None);
    }
    if !request.documents_file.is_file() {
        return Local::Missing;
    }
    let Ok(bytes) = fsutil::read_limited(&request.documents_file, MAXIMUM_PATCH_BYTES) else {
        return Local::Done(None);
    };
    let hash = fsutil::sha256_hex_upper(&bytes);
    match request.known.get(&hash) {
        Some(version) if installed(request, version) => Local::Done(None),
        Some(version) => Local::Done(write(request, version, &bytes, "the Documents copy")),
        None => {
            log::warning(
                AREA,
                &format!("Refused the Documents patch with the unknown hash {hash}"),
            );
            Local::Missing
        }
    }
}

/// Copies the verified Documents file into the pack folder and never touches the network.
pub fn install_local(request: &Request) -> Option<String> {
    match from_documents(request) {
        Local::Done(version) => version,
        Local::Missing => None,
    }
}

/// Installs the community patch release that the signed pack index of `channel` names as a data
/// pack of the new client. Its hash is remembered in `cache`, so the detection and [`ready`] know
/// the release. Returns the release, or why not.
pub fn install_from_feed(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    channel: Channel,
    request: &Request,
    cache: &Path,
    cancel: &Cancel,
) -> Result<String, String> {
    // A missing index is a fetch that failed, never proof that no patch exists.
    let index =
        packs::read_index(bucket, keys, request.game, channel).map_err(|error| match error {
            DeliveryError::NotFound => {
                "the pack index could not be fetched: no content host has it (HTTP 404)".to_owned()
            }
            other => format!("the pack index could not be fetched: {other}"),
        })?;
    let pack = index
        .get(COMMUNITY_PATCH)
        .filter(|pack| pack.kind == PackKind::Data)
        .ok_or_else(|| "the channel's pack index lists no community patch".to_owned())?;
    let manifest =
        packs::read_manifest(bucket, keys, request.game, pack).map_err(|e| e.to_string())?;
    let hash = packs::install_data(bucket, &manifest, &request.game_folder, cancel)
        .map_err(|e| e.to_string())?;
    version::remember_patch_hash(cache, &hash, &pack.release);
    remember_channel_release(cache, channel, &pack.release);
    log::info(
        AREA,
        &format!("Installed the patch {} from the pack feed", pack.release),
    );
    Ok(pack.release.clone())
}

/// Whether the channel's release, or before the feed answered once the newest known patch, is in
/// the data folder of the new client.
pub fn ready(request: &Request) -> bool {
    request
        .channel_release
        .as_ref()
        .or_else(|| newest_known(&request.known))
        .is_some_and(|version| installed(request, version))
}

/// The patch the profile loads was installed from the channel's feed before but is missing or
/// damaged now, so the home offers Repair. A patch never installed is fetched by Install, Update
/// and Play instead.
pub fn needs_repair(request: &Request) -> bool {
    request.enabled && request.channel_release.is_some() && !ready(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    /// A pick is kept per channel, cleared by `None`, and kept from cleanup with the feed's
    /// releases.
    #[test]
    fn a_picked_release_is_per_channel_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("hashes.json");
        remember_channel_release(&cache, Channel::Live, "1.0.1");
        remember_channel_release(&cache, Channel::Test, "1.0.2");
        pick_release(&cache, Channel::Test, Some("1.0.0")).unwrap();
        assert_eq!(
            picked_release(&cache, Channel::Test).as_deref(),
            Some("1.0.0")
        );
        assert_eq!(picked_release(&cache, Channel::Live), None);
        let kept: Vec<String> = kept_releases(&cache)
            .into_iter()
            .map(|p| p.version)
            .collect();
        assert_eq!(kept, ["1.0.0", "1.0.1", "1.0.2"]);
        pick_release(&cache, Channel::Test, None).unwrap();
        assert_eq!(picked_release(&cache, Channel::Test), None);
    }

    const OLD: &[u8] = b"patch 1.0.0";
    const NEW: &[u8] = b"patch 1.0.1";

    struct Fixture {
        dir: tempfile::TempDir,
        known: BTreeMap<String, String>,
    }

    impl Fixture {
        fn new() -> Self {
            let known = [(OLD, "1.0.0"), (NEW, "1.0.1")]
                .map(|(bytes, version)| (fsutil::sha256_hex_upper(bytes), version.to_owned()))
                .into();
            Self {
                dir: tempfile::tempdir().unwrap(),
                known,
            }
        }

        fn documents(&self, bytes: &[u8]) -> PathBuf {
            let path = self.dir.path().join("docs").join("patch.big");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            path
        }

        fn no_documents(&self) -> PathBuf {
            self.dir.path().join("none.big")
        }

        fn game_folder(&self) -> PathBuf {
            self.dir.path().join("zerohour")
        }

        /// The install result and whether the download ran.
        fn run(
            &self,
            game: Game,
            enabled: bool,
            documents: &Path,
            download: Option<&[u8]>,
        ) -> (Option<String>, bool) {
            let request = Request {
                game,
                enabled,
                game_folder: self.game_folder(),
                documents_file: documents.to_owned(),
                known: self.known.clone(),
                channel_release: None,
            };
            // Nothing but the feed downloads, so the copy from Documents is all that runs.
            let _ = download;
            (install_local(&request), false)
        }

        fn archive(&self, version: &str) -> PathBuf {
            datapacks::pack_archive(&self.game_folder(), &pack_of(version))
        }
    }

    #[test]
    fn a_known_documents_file_is_copied_and_found_by_newest() {
        let fx = Fixture::new();
        let docs = fx.documents(NEW);
        let (done, _) = fx.run(Game::ZeroHour, true, &docs, None);
        assert_eq!(done.as_deref(), Some("1.0.1"));
        assert_eq!(fs::read(fx.archive("1.0.1")).unwrap(), NEW);
        assert_eq!(fs::read(&docs).unwrap(), NEW);
        assert_eq!(
            datapacks::newest(&fx.game_folder(), COMMUNITY_PATCH).as_deref(),
            Some("1.0.1")
        );
    }

    #[test]
    fn the_copy_only_install_never_downloads() {
        let fx = Fixture::new();
        let mut request = Request {
            game: Game::ZeroHour,
            enabled: true,
            game_folder: fx.game_folder(),
            documents_file: fx.no_documents(),
            known: fx.known.clone(),
            channel_release: None,
        };
        assert_eq!(install_local(&request), None);
        assert!(!fx.game_folder().exists());
        request.documents_file = fx.documents(NEW);
        assert_eq!(install_local(&request).as_deref(), Some("1.0.1"));
    }

    #[test]
    fn an_unknown_hash_installs_nothing() {
        let fx = Fixture::new();
        let docs = fx.documents(b"modded");
        let (done, _) = fx.run(Game::ZeroHour, true, &docs, Some(b"also modded"));
        assert_eq!(done, None);
        assert!(!fx.game_folder().exists());
    }

    #[test]
    fn disabled_installs_nothing() {
        let fx = Fixture::new();
        let docs = fx.documents(NEW);
        assert_eq!(
            fx.run(Game::ZeroHour, false, &docs, Some(NEW)),
            (None, false)
        );
        assert!(!fx.game_folder().exists());
    }

    #[test]
    fn generals_does_nothing() {
        let fx = Fixture::new();
        let docs = fx.documents(NEW);
        assert_eq!(
            fx.run(Game::Generals, true, &docs, Some(NEW)),
            (None, false)
        );
        assert!(!fx.game_folder().exists());
    }

    #[test]
    fn an_existing_correct_folder_is_not_rewritten() {
        let fx = Fixture::new();
        let docs = fx.documents(NEW);
        fx.run(Game::ZeroHour, true, &docs, None);
        let modified = || {
            fs::metadata(fx.archive("1.0.1"))
                .unwrap()
                .modified()
                .unwrap()
        };
        let before = modified();
        assert_eq!(
            fx.run(Game::ZeroHour, true, &docs, Some(NEW)),
            (None, false)
        );
        let missing = fx.no_documents();
        assert_eq!(
            fx.run(Game::ZeroHour, true, &missing, Some(NEW)),
            (None, false)
        );
        assert_eq!(before, modified());
    }

    #[test]
    fn only_a_patch_installed_before_and_not_in_place_needs_repair() {
        let fx = Fixture::new();
        let mut request = Request {
            game: Game::ZeroHour,
            enabled: true,
            game_folder: fx.game_folder(),
            documents_file: fx.no_documents(),
            known: fx.known.clone(),
            channel_release: None,
        };
        // Never installed: Install, Update and Play fetch it, no Repair.
        assert!(!needs_repair(&request));
        // Installed before, now missing.
        request.channel_release = Some("1.0.1".to_owned());
        assert!(needs_repair(&request));
        // Damaged: the archive no longer hashes to its version.
        fs::create_dir_all(fx.archive("1.0.1").parent().unwrap()).unwrap();
        fs::write(fx.archive("1.0.1"), b"damaged").unwrap();
        assert!(needs_repair(&request));
        // In place.
        fs::write(fx.archive("1.0.1"), NEW).unwrap();
        assert!(!needs_repair(&request));
        // A profile without the patch never asks for it.
        fs::remove_file(fx.archive("1.0.1")).unwrap();
        request.enabled = false;
        assert!(!needs_repair(&request));
    }
}
