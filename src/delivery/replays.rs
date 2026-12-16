//! The signed list of what replays need, and the downloads it leads to.
//!
//! `v1/replays/<target>/<game>.json` names every client release of `target` whose replays can be
//! played (only `windows-i686` has clients now), with the exe CRC
//! it writes and the INI CRC of each data set it can run with, and the community patch releases of
//! those data sets. It pins the hash of each manifest, as a channel pointer does, so an older release
//! installs with the same checks as the current one.
//!
//! What a replay needs goes into `replays\` of the game folder, apart from the versions the channels
//! use. An update and a launch therefore never remove it, and it never changes what Play starts.

use super::{
    Bucket, ContentKeys, DeliveryError, FORMAT, Installed, Manifest, PREFIX, Target,
    format::{FileEntry, is_safe_path},
    install_files, is_release_id,
    packs::{self, PackKind, PackRef},
};
use crate::{
    content::replays::{ReplayIdentity, hex},
    game::{datapacks::COMMUNITY_PATCH, detect::Game, layout, versions},
    platform::fsutil,
    updater::Cancel,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// How many clients and how many community patches are kept for replays, the last played first.
pub const KEPT: usize = 3;
/// Written into a version folder when a replay plays with it.
const PLAYED_FILE: &str = ".last-played";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayIndex {
    pub format: u32,
    pub clients: Vec<ReplayClient>,
    #[serde(default)]
    pub patches: Vec<ReplayPatch>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayClient {
    pub release: String,
    pub manifest_sha256: String,
    pub replay: ReplayIdentity,
    pub data: Vec<ReplayData>,
}

/// One data set of a client and the INI CRC its replays then hold.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayData {
    #[serde(with = "hex")]
    pub ini_crc: u32,
    /// The community patch release, or `None` for the client's own data alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayPatch {
    pub release: String,
    pub manifest_sha256: String,
}

impl ReplayIndex {
    pub fn empty() -> Self {
        Self {
            format: FORMAT,
            clients: Vec::new(),
            patches: Vec::new(),
        }
    }

    /// The newest client that plays a replay with this exe CRC.
    pub fn client_for(&self, exe_crc: u32) -> Option<&ReplayClient> {
        self.clients
            .iter()
            .filter(|client| client.replay.plays(exe_crc))
            .max_by_key(|client| client.replay.build_time)
    }

    pub fn client(&self, release: &str) -> Option<&ReplayClient> {
        self.clients.iter().find(|client| client.release == release)
    }

    pub fn patch(&self, release: &str) -> Option<&ReplayPatch> {
        self.patches.iter().find(|patch| patch.release == release)
    }

    fn parse(bytes: &[u8]) -> Result<Self, DeliveryError> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        // A newer format may change every other field, so its number is read on its own first.
        if let Ok(Format { format }) = serde_json::from_slice(bytes)
            && format > FORMAT
        {
            return Err(DeliveryError::Unsupported(format));
        }
        let index: Self = serde_json::from_slice(bytes)
            .map_err(|error| DeliveryError::Invalid(format!("not a replay list: {error}")))?;
        let named = |release: &str, hash: &str| is_release_id(release) && fsutil::is_hex(hash, 64);
        let valid = index.format == FORMAT
            && index.clients.iter().all(|client| {
                named(&client.release, &client.manifest_sha256)
                    && client
                        .data
                        .iter()
                        .all(|data| data.patch.as_deref().is_none_or(is_release_id))
            })
            && index
                .patches
                .iter()
                .all(|patch| named(&patch.release, &patch.manifest_sha256));
        if valid {
            Ok(index)
        } else {
            Err(DeliveryError::Invalid(
                "the replay list is not valid".to_owned(),
            ))
        }
    }
}

/// The 32-bit Windows client's target, named as the self-update names the launcher's.
pub const WINDOWS_I686: &str = "windows-i686";

/// The target whose replay lists this launcher reads: none outside Windows, where no client of the
/// lists runs.
pub fn this_target() -> Option<&'static str> {
    cfg!(windows).then_some(WINDOWS_I686)
}

/// Where the replay list of `game` for `target` is: each target has its own folder, so a launcher
/// never downloads a client of another system.
pub fn index_key(target: &str, game: Game) -> String {
    format!("{PREFIX}/replays/{target}/{}.json", game.machine_name())
}

/// The signed replay list of `game` for `target`.
pub fn read_index(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    target: &str,
    game: Game,
) -> Result<ReplayIndex, DeliveryError> {
    ReplayIndex::parse(&bucket.read_signed(keys, &index_key(target, game))?)
}

/// What a replay still needs before it plays.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    pub client: Option<ReplayClient>,
    pub patch: Option<ReplayPatch>,
}

impl Needs {
    pub fn is_empty(&self) -> bool {
        self.client.is_none() && self.patch.is_none()
    }
}

/// Downloads what `needs` names into [`layout::replays_dir`] of `target.root`, the game folder, and
/// then removes what was not played for longest. Files a kept version already has are copied. The
/// floor of `target` is not used, because the list and not a channel pointer names the release. The
/// game must not run.
pub fn install(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    needs: &Needs,
    target: &Target,
    cancel: &Cancel,
    progress: &dyn Fn(u64, u64),
) -> Result<(), DeliveryError> {
    let root = layout::replays_dir(target.root);
    // The patch comes first: without it a new client would play the replay with other data.
    if let Some(patch) = &needs.patch {
        let pack = PackRef {
            name: COMMUNITY_PATCH.to_owned(),
            kind: PackKind::Data,
            release: patch.release.clone(),
            manifest_sha256: patch.manifest_sha256.clone(),
            sequence: 0,
            title: None,
            summary: None,
            required: false,
        };
        let manifest = packs::read_manifest(bucket, keys, game, &pack)?;
        packs::install_data(bucket, &manifest, &root, cancel)?;
        mark_played(&layout::version_folder(
            &root,
            COMMUNITY_PATCH,
            &patch.release,
        ))?;
    }
    if let Some(client) = &needs.client {
        let installed =
            install_client(bucket, keys, game, client, target, &root, cancel, progress)?;
        mark_played(&layout::versions_dir(&root).join(&installed.version))?;
    }
    prune(&root)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn install_client(
    bucket: &dyn Bucket,
    keys: &ContentKeys,
    game: Game,
    client: &ReplayClient,
    target: &Target,
    root: &Path,
    cancel: &Cancel,
    progress: &dyn Fn(u64, u64),
) -> Result<Installed, DeliveryError> {
    let bytes = bucket.read_signed(keys, &manifest_key(game, &client.release))?;
    if !fsutil::sha256_hex_upper(&bytes).eq_ignore_ascii_case(&client.manifest_sha256) {
        return Err(DeliveryError::Invalid(
            "the manifest is not the one the replay list names".to_owned(),
        ));
    }
    let mut manifest = Manifest::parse(&bytes, game, &client.release)?;
    // An older manifest has no identity, and the list then says which replays the version plays.
    manifest.replay = Some(client.replay.clone());
    let target = Target { root, ..*target };
    install_files(
        bucket,
        game,
        manifest,
        0,
        &target,
        root.parent(),
        cancel,
        progress,
    )
}

pub fn manifest_key(game: Game, release: &str) -> String {
    format!(
        "{PREFIX}/releases/{}/{release}/manifest.json",
        game.machine_name()
    )
}

/// Notes that a replay plays with this version folder, so it is kept over the others.
pub fn mark_played(folder: &Path) -> io::Result<()> {
    // Writing nothing over an empty file would leave its time as it was.
    let now = chrono::Utc::now().to_rfc3339();
    fs::write(folder.join(PLAYED_FILE), now)
}

/// Keeps the [`KEPT`] last played folders of each name in `versions\` of the replay folder `root`.
/// Returns the names removed.
pub fn prune(root: &Path) -> io::Result<Vec<String>> {
    let mut by_name: BTreeMap<String, Vec<(SystemTime, PathBuf)>> = BTreeMap::new();
    for entry in fs::read_dir(layout::versions_dir(root))?.flatten() {
        let folder = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Some((name, _)) = layout::split_version_folder(&folder) else {
            continue;
        };
        let path = entry.path();
        let played = fs::metadata(path.join(PLAYED_FILE))
            .or_else(|_| fs::metadata(&path))
            .and_then(|meta| meta.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        by_name
            .entry(name.to_owned())
            .or_default()
            .push((played, path));
    }
    let mut removed = Vec::new();
    for folders in by_name.values_mut() {
        folders.sort_by(|a, b| b.cmp(a));
        for (_, path) in folders.iter().skip(KEPT) {
            if fs::remove_dir_all(path).is_ok() {
                removed.extend(
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned()),
                );
            }
        }
    }
    Ok(removed)
}

/// Every whole client version for replays of the game folder `game_folder`.
pub fn clients(game_folder: &Path, game: Game) -> Vec<versions::Version> {
    versions::list(&layout::replays_dir(game_folder), game)
}

/// The baseline pack of a manifest.
pub(super) fn baseline_entry(game: Game, files: &[FileEntry]) -> Option<&FileEntry> {
    let prefix = format!(
        "data/{}",
        crate::game::datapacks::baseline(game, "").folder_name()
    );
    files.iter().find(|file| {
        is_safe_path(&file.path)
            && file.path.replace('\\', "/").starts_with(&prefix)
            && file.path.ends_with(".gpk")
    })
}
