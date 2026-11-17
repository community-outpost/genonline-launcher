//! A whole valid target, client and official packs (PATCH_FORMAT 6.2, 6.4 step 5, phase B2),
//! and the start-up recovery of the store and the pack folders.
//!
//! [`install_target`] plans everything before it downloads (pack scope, the variant and options
//! of each pack), downloads every missing object of the client and the packs in one plan, builds
//! every pack folder and the new client folder, and only then switches: every pack's
//! `current.json` first, the client last (6.4 step 5). Nothing is switched while a process runs
//! from any client folder; a failure before the client swap leaves the installed client as it was
//! and puts back every `current.json` it had already switched, and so does a failed client swap.

use super::{
    AREA, Installed, ObjectReport, Target, V2Client, V2Game,
    client_folder::{ClientFolders, ClientProcesses},
    packs::{PackChoice, PackFolders, PackRecord, check_scope, release_files, select},
    safe_segment,
    store::{InstallError, ObjectStore, check_cancel, guard},
    windows_key,
};
use crate::{fsutil, log, paths::AppPaths, updater::Cancel};

use std::{
    collections::{BTreeMap, HashSet},
    fs,
};

/// One official pack after [`install_target`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackInstalled {
    pub name: String,
    /// What `current.json` names now.
    pub record: PackRecord,
    /// What it named before, if anything.
    pub previous: Option<PackRecord>,
}

/// What [`install_target`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetInstalled {
    /// The client release the channel runs now.
    pub client: Installed,
    /// The release that was moved to `client\<channel>\releases\<game>\` by a swap; `None` when
    /// no client was
    /// installed or the target's client already was (then there was no swap).
    pub previous_client: Option<String>,
    /// Whether the client folder was swapped.
    pub swapped: bool,
    pub packs: Vec<PackInstalled>,
    pub objects: ObjectReport,
}

/// The player's pack settings the install applies (5.2): the game's vertical resolution and a
/// choice per pack name (a pack without one gets the defaults).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackSettings {
    pub height: u32,
    pub choices: BTreeMap<String, PackChoice>,
}

/// Installs a whole valid target (6.4 step 5): plan (scope, selection), cache the manifests,
/// download every missing object of the client and the official packs in one plan, build every
/// pack folder and the client folder, refuse while a game process runs from any client folder,
/// switch every pack's `current.json`, then swap the client. The channel and game are the target
/// pointer's (the check matched them against the ones asked for): the client goes to
/// `client\<channel>\<game>\`, the packs to `packs\<game>\<name>\`.
pub async fn install_target(
    client: &V2Client,
    target: &Target,
    paths: &AppPaths,
    settings: &PackSettings,
    processes: &dyn ClientProcesses,
    free_space: &dyn crate::updater::diskspace::FreeSpace,
    cancel: &Cancel,
) -> Result<TargetInstalled, InstallError> {
    let store = ObjectStore::new(paths);
    let game = target.pointer.game;
    let folders = ClientFolders::new(paths, &target.pointer.channel, game)?;

    // Plan: nothing is downloaded or written before every pack passed its scope.
    let mut names = HashSet::new();
    let mut plan = Vec::with_capacity(target.packs.len());
    for release in &target.packs {
        let packs = PackFolders::new(paths, game, &release.name)?;
        if !names.insert(windows_key(&release.name)) {
            return Err(InstallError::Unsafe(format!(
                "pack {} is listed twice",
                release.name
            )));
        }
        check_scope(&release.name, release_files(release), &release.exclude)
            .map_err(|e| InstallError::Unsafe(format!("pack {}: {e}", release.name)))?;
        let choice = settings
            .choices
            .get(&release.name)
            .cloned()
            .unwrap_or_default();
        let selection = select(release, settings.height, &choice);
        let files: Vec<_> = selection.files(release)?.into_iter().cloned().collect();
        plan.push((release, packs, selection, files));
    }
    check_cancel(cancel)?;

    cache_manifests(&store, target);
    let mut all = target.client.files.clone();
    for (_, _, _, files) in &plan {
        all.extend(files.iter().cloned());
    }
    let objects = client
        .fetch_objects(&all, &store, free_space, cancel)
        .await?;

    // Build everything before switching anything.
    let mut built = Vec::with_capacity(plan.len());
    for (release, packs, selection, _) in &plan {
        let (record, _) = packs.build(&store, release, selection, cancel)?;
        built.push((packs, record));
    }
    let pin = &target.pointer.client;
    let wanted = Installed {
        id: target.client.id.clone(),
        manifest_sha256: pin.sha256.to_ascii_lowercase(),
    };
    let swap = folders.current_release().as_ref() != Some(&wanted)
        || folders.installed().as_ref() != Some(&wanted);
    if swap {
        folders.build(&store, &target.client, &pin.sha256, cancel)?;
    }
    check_cancel(cancel)?;
    if processes.runs_from(&paths.client_folders()) {
        return Err(InstallError::GameRunning);
    }

    // Packs first (6.4 step 5).
    let mut switched: Vec<(&PackFolders, Option<PackRecord>)> = Vec::new();
    let mut installed = Vec::with_capacity(built.len());
    for (packs, record) in &built {
        let current = packs.current();
        if current.as_ref() == Some(record) {
            installed.push(PackInstalled {
                name: packs.name().to_owned(),
                record: record.clone(),
                previous: current,
            });
            continue;
        }
        match packs.switch(&record.folder, processes) {
            Ok(previous) => {
                switched.push((packs, previous.clone()));
                installed.push(PackInstalled {
                    name: packs.name().to_owned(),
                    record: record.clone(),
                    previous,
                });
            }
            Err(error) => {
                restore(&switched);
                return Err(error);
            }
        }
    }

    // The client last.
    let (client_installed, previous_client) = if swap {
        match folders.swap(&store, processes) {
            Ok(swapped) => (swapped.installed, swapped.previous),
            Err(error) => {
                restore(&switched);
                return Err(error);
            }
        }
    } else {
        (wanted, None)
    };
    Ok(TargetInstalled {
        client: client_installed,
        previous_client,
        swapped: swap,
        packs: installed,
        objects,
    })
}

/// Puts back every `current.json` an install switched (in reverse order); a failure is logged.
fn restore(switched: &[(&PackFolders, Option<PackRecord>)]) {
    for (packs, previous) in switched.iter().rev() {
        if let Err(error) = packs.restore(previous.as_ref()) {
            log::error(
                AREA,
                &format!(
                    "Could not put back {} after a failed install",
                    packs.current_file().display()
                ),
                &error,
            );
        }
    }
}

/// Caches the client manifest and every pack manifest (7.1); a failure is logged only.
fn cache_manifests(store: &ObjectStore, target: &Target) {
    let pin = &target.pointer.client;
    let game = target.pointer.game;
    if let Err(error) = store.cache_client_manifest(
        game,
        &pin.id,
        &target.client_manifest.body,
        &target.client_manifest.signature,
    ) {
        log::warning(
            AREA,
            &format!("Could not cache the client manifest {}: {error}", pin.id),
        );
    }
    for (release, manifest) in target.packs.iter().zip(&target.pack_manifests) {
        if let Err(error) = store.cache_pack_manifest(
            game,
            &release.name,
            &release.id,
            &manifest.body,
            manifest.signature.as_deref(),
        ) {
            log::warning(
                AREA,
                &format!(
                    "Could not cache the pack manifest {} {}: {error}",
                    release.name, release.id
                ),
            );
        }
    }
}

/// What [`recover_at_startup`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartupRecovery {
    /// Interrupted pack builds (`packs\<game>\<name>\.<folder>.partial\`) deleted.
    pub partial_packs: usize,
}

/// Start-up recovery of the v2 store and pack folders (7.1, 6.4), called by the home before any
/// install: clears `store\tmp\` ([`ObjectStore::clear_tmp`]) and deletes every interrupted pack
/// build of both games. A pack folder that is a link or junction is skipped (logged), never
/// followed. Client folders recover per channel and game with [`ClientFolders::recover`].
pub fn recover_at_startup(paths: &AppPaths) -> Result<StartupRecovery, InstallError> {
    let store = ObjectStore::new(paths);
    store.clear_tmp()?;
    guard(paths.local_root(), &paths.pack_folders())?;
    let mut report = StartupRecovery::default();
    for game in V2Game::ALL {
        report.partial_packs += recover_game_packs(paths, &store, game)?;
    }
    store.protect()?;
    Ok(report)
}

/// The interrupted pack builds of `game` (`packs\<game>\`) deleted; a link is skipped.
fn recover_game_packs(
    paths: &AppPaths,
    store: &ObjectStore,
    game: V2Game,
) -> Result<usize, InstallError> {
    let dir = paths.pack_folders().join(game.machine_name());
    guard(paths.local_root(), &dir)?;
    let mut partial = 0;
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(partial);
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if !safe_segment(&name) {
            continue;
        }
        if fsutil::is_reparse_point(&path)? {
            log::warning(
                AREA,
                &format!("{} is a link; it is not recovered", path.display()),
            );
            continue;
        }
        if !path.is_dir() {
            continue;
        }
        partial += PackFolders::new(paths, game, &name)?.recover(store)?;
    }
    Ok(partial)
}
