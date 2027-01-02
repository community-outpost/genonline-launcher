//! The check of an installed item before Play: its folder is compared with the files its record
//! lists. What does not belong is deleted, and what is missing or changed is downloaded again.

use super::{
    CatalogError, S3Location,
    install::{
        Phase, Progress, Running, download_bucket, install_running, remove_tree, remove_unlisted,
        staging,
    },
    installed::{self, Installed, SavedFile},
    source::{self, S3Object},
};
use crate::{
    platform::{fsutil, log},
    updater::{
        Cancel,
        diskspace::{self, SystemFreeSpace},
    },
};
use md5::{Digest, Md5};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};

const HASH_THREADS: usize = 4;

/// Checks every file of the installed item `id` and repairs what is wrong. Only a repair needs the
/// internet. An item whose record lists no files, from an older launcher, is left as it is.
pub fn check(
    game_folder: &Path,
    id: &str,
    progress: &mut dyn FnMut(Progress),
    cancel: &Cancel,
) -> Result<(), CatalogError> {
    let _running = Running::start(game_folder, id)?;
    let installed = installed::find(game_folder, id)
        .ok_or_else(|| CatalogError::NotInstalled(id.to_owned()))?;
    let Some(files) = installed::saved_files(&installed.folder) else {
        return Ok(());
    };
    let damaged = clean_and_compare(&installed.folder, &files, progress, cancel)?;
    if damaged.is_empty() {
        return Ok(());
    }
    for file in &damaged {
        log::warning(
            "Catalog",
            &format!("{id}: {} is missing or changed", file.name),
        );
    }
    // `None` when a file came from an archive, which has no single files to fetch.
    let objects: Option<Vec<S3Object>> = damaged
        .iter()
        .map(|file| {
            Some(S3Object {
                key: file.server_name.clone()?,
                size: file.size,
                md5: source::md5_from_hex(&file.md5),
            })
        })
        .collect();
    if let (Some(location), Some(objects)) = (&installed.item.s3, objects) {
        return repair_files(
            game_folder,
            &installed,
            location,
            &damaged,
            &objects,
            progress,
            cancel,
        );
    }
    // The archive and its unpacked files take at most this much.
    need_space(
        game_folder,
        files.iter().map(|file| file.size).sum::<u64>() * 2,
    )?;
    install_running(game_folder, &installed.item, true, progress, cancel).map(drop)
}

/// Deletes what `files` does not list from `folder`, and gives the listed files that are missing
/// or changed.
pub(super) fn clean_and_compare<'a>(
    folder: &Path,
    files: &'a [SavedFile],
    progress: &mut dyn FnMut(Progress),
    cancel: &Cancel,
) -> Result<Vec<&'a SavedFile>, CatalogError> {
    let names = files.iter().map(|file| file.name.as_str());
    remove_unlisted(folder, names.chain([installed::RECORD]))?;
    let paths: Vec<PathBuf> = files
        .iter()
        .map(|file| below(folder, &file.name))
        .collect::<Result<_, _>>()?;
    let found = hash_files(&paths, progress, cancel)?;
    Ok(files
        .iter()
        .zip(found)
        .filter(|(file, found)| {
            found
                .as_ref()
                .is_none_or(|(size, md5)| *size != file.size || *md5 != file.md5)
        })
        .map(|(file, _)| file)
        .collect())
}

fn below(folder: &Path, name: &str) -> Result<PathBuf, CatalogError> {
    fsutil::resolve_below(folder, name).map_err(|_| CatalogError::Unsafe(format!("{name:?}")))
}

/// Refuses a download of `bytes` into the staging folder when the disk has no room for it.
fn need_space(game_folder: &Path, bytes: u64) -> Result<(), CatalogError> {
    Ok(diskspace::ensure(
        &SystemFreeSpace,
        &[(staging(game_folder)?, bytes)],
    )?)
}

/// Downloads only the `damaged` files, which are `objects` in the bucket, then moves them into place.
fn repair_files(
    game_folder: &Path,
    installed: &Installed,
    location: &S3Location,
    damaged: &[&SavedFile],
    objects: &[S3Object],
    progress: &mut dyn FnMut(Progress),
    cancel: &Cancel,
) -> Result<(), CatalogError> {
    need_space(game_folder, objects.iter().map(|object| object.size).sum())?;
    let folder = staging(game_folder)?.join(format!("{}.repair", installed.id));
    download_bucket(
        &source::client()?,
        location,
        objects,
        &folder,
        cancel,
        progress,
    )?;
    for (file, object) in damaged.iter().zip(objects) {
        let from = below(&folder, &object.key)?;
        let to = below(&installed.folder, &file.name)?;
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fsutil::clear_readonly(&to);
        fs::rename(from, &to)?;
        log::info("Catalog", &format!("Repaired {}", to.display()));
    }
    remove_tree(&folder);
    Ok(())
}

/// The size and MD5 of each of `paths`, read on a few threads. `None` for one that is missing.
pub(super) fn hash_files(
    paths: &[PathBuf],
    progress: &mut dyn FnMut(Progress),
    cancel: &Cancel,
) -> Result<Vec<Option<(u64, String)>>, CatalogError> {
    let sizes: Vec<Option<u64>> = paths
        .iter()
        .map(|path| fs::metadata(path).ok().filter(fs::Metadata::is_file))
        .map(|meta| meta.map(|meta| meta.len()))
        .collect();
    let total = sizes.iter().flatten().sum();
    let found: Vec<OnceLock<(u64, String)>> = paths.iter().map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    let hash_next = |read: mpsc::Sender<u64>| -> Result<(), CatalogError> {
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(path) = paths.get(at) else {
                return Ok(());
            };
            if let Some(size) = sizes[at] {
                let md5 = md5_of(path, cancel, &mut |bytes| {
                    let _ = read.send(bytes);
                })?;
                let _ = found[at].set((size, source::lower_hex(&md5)));
            }
        }
    };
    thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        let workers: Vec<_> = (0..HASH_THREADS)
            .map(|_| {
                let (sender, hash_next) = (sender.clone(), &hash_next);
                scope.spawn(move || hash_next(sender))
            })
            .collect();
        drop(sender);
        let mut done = 0;
        for bytes in receiver {
            done += bytes;
            progress(Progress {
                phase: Phase::Checking,
                done,
                total: Some(total),
            });
        }
        workers
            .into_iter()
            .try_for_each(|worker| worker.join().expect("a hashing thread panicked"))
    })?;
    Ok(found.into_iter().map(OnceLock::into_inner).collect())
}

/// The MD5 of `file`, with the bytes of each read given to `read`.
pub(super) fn md5_of(
    file: &Path,
    cancel: &Cancel,
    read: &mut dyn FnMut(u64),
) -> Result<[u8; 16], CatalogError> {
    let mut hasher = Md5::new();
    let mut reader = fs::File::open(file)?;
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        cancel.check()?;
        let bytes = reader.read(&mut buffer)?;
        if bytes == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&buffer[..bytes]);
        read(bytes as u64);
    }
}
