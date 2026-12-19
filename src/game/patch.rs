//! Community Patch version detection.
//!
//! The patch comes from the signed pack feed (`delivery::packs`), whose install remembers the
//! hash of each release in `community-patch-versions.json`. Detection reads the pack of the new
//! client that its data packs load and names its version from those hashes and the configured
//! ones, and never asks the network.

use crate::{
    game::{
        datapacks,
        version::{self, PatchStatus},
    },
    platform::fsutil,
    settings::config::UpdaterSettings,
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const STABILITY_ATTEMPTS: usize = 3;
const STABILITY_DELAY: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchResult {
    pub status: PatchStatus,
    pub sha256: Option<String>,
}

impl PatchResult {
    fn of(status: PatchStatus, sha256: Option<String>) -> Self {
        Self { status, sha256 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    length: u64,
    modified: Option<SystemTime>,
}

fn stamp(path: &Path) -> std::io::Result<Stamp> {
    let metadata = std::fs::metadata(path)?;
    Ok(Stamp {
        length: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// Hashes the file and re-checks its stamp, with up to three attempts 250 ms
/// apart, then an error because the file is still being written.
fn stable_sha256(path: &Path) -> std::io::Result<String> {
    for attempt in 0..STABILITY_ATTEMPTS {
        let before = stamp(path)?;
        let hash = fsutil::sha256_file_hex_upper(path)?;
        if before == stamp(path)? {
            return Ok(hash);
        }
        if attempt + 1 < STABILITY_ATTEMPTS {
            std::thread::sleep(STABILITY_DELAY);
        }
    }
    Err(std::io::Error::other(
        "The Community Patch file is still being changed",
    ))
}

/// Names the community patch the data packs of a new client load. `settings` and `cache_path` give the known release hashes.
pub struct PatchDetector {
    settings: UpdaterSettings,
    cache_path: PathBuf,
}

impl PatchDetector {
    pub fn new(settings: &UpdaterSettings, cache_path: PathBuf) -> Self {
        Self {
            settings: settings.clone(),
            cache_path,
        }
    }

    pub fn release_page(&self, status: &PatchStatus) -> Option<String> {
        match status {
            PatchStatus::Recognized(version) if !version.trim().is_empty() => {
                self.settings.community_patch_release_page(version)
            }
            _ => None,
        }
    }

    /// `pack_folder` is the game folder of the new client, which loads the patch as a data pack:
    /// only the pack the channel loads counts (`recorded`, the release its feed installed, else
    /// the newest). Without a new client or a pack the patch is `Missing`, a hash no published
    /// release has is `Unrecognized`, and an unreadable or still-changing file is
    /// `VerificationUnavailable`, which the next call retries.
    pub async fn detect(
        &self,
        pack_folder: Option<&Path>,
        recorded: Option<String>,
    ) -> PatchResult {
        let detector = Self::new(&self.settings, self.cache_path.clone());
        let folder = pack_folder.map(Path::to_path_buf);
        tokio::task::spawn_blocking(move || detector.detect_blocking(folder.as_deref(), recorded))
            .await
            .unwrap_or_else(|_| PatchResult::of(PatchStatus::VerificationUnavailable, None))
    }

    /// [`Self::detect`] for a caller that is off the UI thread already.
    pub fn detect_blocking(
        &self,
        pack_folder: Option<&Path>,
        recorded: Option<String>,
    ) -> PatchResult {
        let Some(folder) = pack_folder else {
            return PatchResult::of(PatchStatus::Missing, None);
        };
        let Some(release) = datapacks::community_patch_release(folder, recorded) else {
            return PatchResult::of(PatchStatus::Missing, None);
        };
        let archive = datapacks::pack_archive(
            folder,
            &datapacks::PackName {
                name: datapacks::COMMUNITY_PATCH.to_owned(),
                version: release,
            },
        );
        match stable_sha256(&archive) {
            Ok(hash) => PatchResult::of(self.status_of(&hash), Some(hash)),
            Err(_) => PatchResult::of(PatchStatus::VerificationUnavailable, None),
        }
    }

    fn status_of(&self, hash: &str) -> PatchStatus {
        match version::known_patch_hashes(&self.settings, &self.cache_path).get(hash) {
            Some(found) => PatchStatus::Recognized(found.clone()),
            None => PatchStatus::Unrecognized,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn settings() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    fn detector(docs: &Path) -> PatchDetector {
        PatchDetector::new(&settings(), docs.join("versions.json"))
    }

    #[tokio::test]
    async fn with_a_new_client_only_its_installed_pack_counts() {
        let dir = tempfile::tempdir().unwrap();
        let game = tempfile::tempdir().unwrap();
        let detector = detector(dir.path());
        let hash = fsutil::sha256_hex_upper(b"build C");
        version::remember_patch_hash(&dir.path().join("versions.json"), &hash, "1.0.1");
        let folder = Some(game.path());
        assert_eq!(
            detector.detect(None, None).await.status,
            PatchStatus::Missing
        );
        assert_eq!(
            detector.detect(folder, None).await.status,
            PatchStatus::Missing
        );
        let pack = |version: &str| {
            datapacks::pack_archive(
                game.path(),
                &datapacks::PackName {
                    name: datapacks::COMMUNITY_PATCH.to_owned(),
                    version: version.to_owned(),
                },
            )
        };
        fs::create_dir_all(pack("1.0.1").parent().unwrap()).unwrap();
        fs::write(pack("1.0.1"), b"build C").unwrap();
        let result = detector.detect(folder, None).await;
        assert_eq!(result.status, PatchStatus::Recognized("1.0.1".into()));
        assert_eq!(result.sha256.as_deref(), Some(hash.as_str()));
        fs::create_dir_all(pack("1.0.2").parent().unwrap()).unwrap();
        fs::write(pack("1.0.2"), b"tampered").unwrap();
        assert_eq!(
            detector.detect(folder, None).await.status,
            PatchStatus::Unrecognized
        );
        // The channel loads the release its feed installed, not the newest on disk.
        assert_eq!(
            detector.detect(folder, Some("1.0.1".into())).await.status,
            PatchStatus::Recognized("1.0.1".into())
        );
    }

    #[test]
    fn release_page_only_for_recognised_versions() {
        let dir = tempfile::tempdir().unwrap();
        let detector = detector(dir.path());
        let page = detector
            .release_page(&PatchStatus::Recognized("v1.2 beta".into()))
            .unwrap();
        assert!(page.starts_with("https://"));
        assert!(page.contains("v1.2%20beta"), "{page}");
        assert_eq!(detector.release_page(&PatchStatus::Missing), None);
        assert_eq!(
            detector.release_page(&PatchStatus::VerificationUnavailable),
            None
        );
    }
}
