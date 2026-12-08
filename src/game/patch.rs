//! Community Patch version detection.
//!
//! The patch comes from the signed pack feed (`delivery::packs`), whose install remembers the
//! hash of each release in `community-patch-versions.json`. Detection reads the patch file of
//! the player's game data and names its version from those hashes and the configured ones, and
//! never asks the network.

use crate::{
    game::{
        datapacks,
        version::{self, PatchStatus},
    },
    platform::{fsutil, log},
    settings::config::UpdaterSettings,
};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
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

#[derive(Default)]
struct Cache {
    generation: u64,
    stamp: Option<Stamp>,
    result: Option<PatchResult>,
}

pub struct PatchDetector {
    settings: UpdaterSettings,
    patch_file: PathBuf,
    cache_path: PathBuf,
    gate: tokio::sync::Mutex<()>,
    cache: Mutex<Cache>,
}

impl PatchDetector {
    /// `documents_data` is the Documents data directory the patch file lives below.
    pub fn new(settings: &UpdaterSettings, documents_data: &Path, cache_path: PathBuf) -> Self {
        let patch_file = fsutil::resolve_below(documents_data, &settings.community_patch.file)
            .unwrap_or_else(|_| documents_data.join(&settings.community_patch.file));
        Self {
            settings: settings.clone(),
            patch_file,
            cache_path,
            gate: tokio::sync::Mutex::new(()),
            cache: Mutex::new(Cache::default()),
        }
    }

    pub fn patch_file(&self) -> &Path {
        &self.patch_file
    }

    /// Forgets the last result (the file changed on disk).
    pub fn invalidate(&self) {
        let mut cache = self.lock_cache();
        cache.generation += 1;
        cache.stamp = None;
        cache.result = None;
    }

    fn lock_cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    /// with one, only the pack the channel loads counts (`recorded`, the release its feed
    /// installed, else the newest), otherwise the Documents copy. A missing file is `Missing`, a hash no published release has is `Unrecognized`, and an
    /// unreadable or still-changing file is `VerificationUnavailable`, which the next call retries.
    pub async fn detect(
        &self,
        pack_folder: Option<&Path>,
        recorded: Option<String>,
    ) -> PatchResult {
        if let Some(folder) = pack_folder {
            return self.detect_pack(folder, recorded).await;
        }
        if !self.patch_file.is_file() {
            return PatchResult::of(PatchStatus::Missing, None);
        }
        let _guard = self.gate.lock().await;
        let Ok(current) = stamp(&self.patch_file) else {
            return PatchResult::of(PatchStatus::VerificationUnavailable, None);
        };
        let generation = {
            let cache = self.lock_cache();
            if cache.stamp == Some(current)
                && let Some(result) = &cache.result
            {
                return result.clone();
            }
            cache.generation
        };
        let path = self.patch_file.clone();
        let hash = match tokio::task::spawn_blocking(move || stable_sha256(&path)).await {
            Ok(Ok(hash)) => hash,
            Ok(Err(error)) => {
                log::warning(
                    "Community patch",
                    &format!("Could not hash the patch: {error}"),
                );
                return PatchResult::of(PatchStatus::VerificationUnavailable, None);
            }
            Err(_) => return PatchResult::of(PatchStatus::VerificationUnavailable, None),
        };
        let status = self.status_of(&hash);
        let result = PatchResult::of(status, Some(hash));
        self.remember(current, generation, &result);
        result
    }

    async fn detect_pack(&self, folder: &Path, recorded: Option<String>) -> PatchResult {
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
        let hash = match tokio::task::spawn_blocking(move || stable_sha256(&archive)).await {
            Ok(Ok(hash)) => hash,
            _ => return PatchResult::of(PatchStatus::VerificationUnavailable, None),
        };
        let status = self.status_of(&hash);
        PatchResult::of(status, Some(hash))
    }

    fn status_of(&self, hash: &str) -> PatchStatus {
        match version::known_patch_hashes(&self.settings, &self.cache_path).get(hash) {
            Some(found) => PatchStatus::Recognized(found.clone()),
            None => PatchStatus::Unrecognized,
        }
    }

    fn remember(&self, original: Stamp, generation: u64, result: &PatchResult) {
        let mut cache = self.lock_cache();
        if cache.generation == generation && stamp(&self.patch_file).ok() == Some(original) {
            cache.stamp = Some(original);
            cache.result = Some(result.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const ENTRY: &str = "500_900_CommunityPatch_CoreINI.big";

    fn settings() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    fn write_patch(docs: &Path, contents: &[u8]) {
        let path = docs.join("GeneralsOnlineGameData").join(ENTRY);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn detector(docs: &Path) -> PatchDetector {
        PatchDetector::new(&settings(), docs, docs.join("versions.json"))
    }

    #[tokio::test]
    async fn a_remembered_hash_names_the_version_and_a_missing_file_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let detector = detector(dir.path());
        assert_eq!(
            detector.detect(None, None).await.status,
            PatchStatus::Missing
        );
        write_patch(dir.path(), b"build A");
        let hash = fsutil::sha256_hex_upper(b"build A");
        version::remember_patch_hash(&dir.path().join("versions.json"), &hash, "7.7.7");
        let result = detector.detect(None, None).await;
        assert_eq!(result.status, PatchStatus::Recognized("7.7.7".into()));
        assert_eq!(result.sha256.as_deref(), Some(hash.as_str()));
    }

    #[tokio::test]
    async fn an_unknown_hash_is_unrecognized_without_any_network() {
        let dir = tempfile::tempdir().unwrap();
        write_patch(dir.path(), b"build B");
        let result = detector(dir.path()).detect(None, None).await;
        assert_eq!(result.status, PatchStatus::Unrecognized);
    }

    #[tokio::test]
    async fn with_a_new_client_only_its_installed_pack_counts() {
        let dir = tempfile::tempdir().unwrap();
        let game = tempfile::tempdir().unwrap();
        let detector = detector(dir.path());
        let hash = fsutil::sha256_hex_upper(b"build C");
        version::remember_patch_hash(&dir.path().join("versions.json"), &hash, "1.0.1");
        // A verified Documents copy is not what the new client loads.
        write_patch(dir.path(), b"build C");
        let folder = Some(game.path());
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
