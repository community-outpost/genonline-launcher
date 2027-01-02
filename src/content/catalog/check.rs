//! The size and MD5 of an item's files, which its record lists.

use super::{
    CatalogError,
    install::{Phase, Progress},
    source,
};
use crate::updater::Cancel;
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
