//! Installs the community patch as a data pack of the new client (S4b): the verified legacy patch
//! file of Documents, or the GitHub release when there is none, becomes
//! `<game folder>\versions\community_patch@<version>\community_patch.gpk`. A file whose hash is
//! not a known version is never installed. This stands in until the feed carries packs.

use crate::{
    datapacks::{self, COMMUNITY_PATCH, PackName},
    detect::Game,
    fsutil, log,
};
use std::{collections::BTreeMap, path::PathBuf};

const AREA: &str = "Community patch";
const MAXIMUM_PATCH_BYTES: u64 = 128 * 1024 * 1024;

/// What [`install`] needs to know about the world. `known` maps an upper-case SHA-256 to a version.
pub struct Request {
    pub game: Game,
    pub enabled: bool,
    pub game_folder: PathBuf,
    pub documents_file: PathBuf,
    pub known: BTreeMap<String, String>,
}

/// The newest version `known` names.
fn newest_known(known: &BTreeMap<String, String>) -> Option<&String> {
    known.values().max_by(|a, b| {
        datapacks::version_key(a)
            .cmp(&datapacks::version_key(b))
            .then_with(|| a.cmp(b))
    })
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

/// What the Documents file decided.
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

/// Like [`install_local`], and when there is no usable Documents file it downloads the newest
/// known version through `download` and installs it once its hash is verified.
pub fn install(
    request: &Request,
    download: impl FnOnce(&str) -> Option<Vec<u8>>,
) -> Option<String> {
    if let Local::Done(version) = from_documents(request) {
        return version;
    }
    let version = newest_known(&request.known)?;
    if installed(request, version) {
        return None;
    }
    let bytes = download(version)?;
    let hash = fsutil::sha256_hex_upper(&bytes);
    if request.known.get(&hash) != Some(version) {
        log::warning(
            AREA,
            &format!("Refused the downloaded patch with the unknown hash {hash}"),
        );
        return None;
    }
    write(request, version, &bytes, "the GitHub release")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        fs,
        path::{Path, PathBuf},
    };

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
            };
            let called = Cell::new(false);
            let result = install(&request, |_| {
                called.set(true);
                download.map(<[u8]>::to_vec)
            });
            (result, called.get())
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
    fn without_a_documents_file_the_newest_release_is_downloaded_and_verified() {
        let fx = Fixture::new();
        let missing = fx.no_documents();
        let (done, called) = fx.run(Game::ZeroHour, true, &missing, Some(NEW));
        assert!(called);
        assert_eq!(done.as_deref(), Some("1.0.1"));
        assert_eq!(fs::read(fx.archive("1.0.1")).unwrap(), NEW);
    }

    #[test]
    fn a_download_that_is_not_the_asked_version_is_refused() {
        let fx = Fixture::new();
        let missing = fx.no_documents();
        assert_eq!(fx.run(Game::ZeroHour, true, &missing, Some(OLD)).0, None);
        assert_eq!(
            fx.run(Game::ZeroHour, true, &missing, Some(b"junk")).0,
            None
        );
        assert!(!fx.game_folder().exists());
    }
}
