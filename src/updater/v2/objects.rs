//! Object download (PATCH_FORMAT 6.2, phase B1): each file body the store lacks is fetched as
//! `<base>/v2/objects/<aa>/<sha256>.zst`, streamed into `store\tmp\<token>.part` while it is
//! zstd-decompressed and hashed in one pass, and admitted to the store only once its size and
//! SHA-256 match. More than `zsize` downloaded bytes or more than `size` decompressed bytes stop
//! that base; a mismatch deletes the part and tries the next base; when every base that answered
//! served a wrong body, it is an integrity failure (6.6). Four objects download at a time, with
//! the phase A rules (https only, no redirects, no proxy, connect timeout) and an idle timeout
//! instead of a total time. Not resumable per object yet: an interrupted object starts over. A
//! panic inside the decoder counts as a corrupt object on that base (phase B2).

use super::{
    FileEntry, V2Client,
    fetch::below,
    store::{InstallError, ObjectStore, VerifiedPart, check_cancel},
};
use crate::updater::{Cancel, diskspace};
use reqwest::StatusCode;
use ruzstd::decoding::StreamingDecoder;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;
use url::Url;

/// Objects downloaded at the same time (6.2 step 3).
pub const PARALLEL_OBJECTS: usize = 4;

/// What [`V2Client::fetch_objects`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectReport {
    /// Objects downloaded and admitted.
    pub downloaded: usize,
    /// Distinct bodies already in the store (or empty files, which need no object).
    pub reused: usize,
    /// Compressed bytes received for the admitted objects.
    pub bytes: u64,
}

/// Why one base did not deliver one object.
#[derive(Debug)]
enum Attempt {
    /// The base did not answer usefully (HTTP error, timeout, connection lost).
    Unreachable(String),
    /// The base served bytes that are not the object (over `zsize`, not zstd, over `size`, wrong
    /// size or hash).
    Corrupt(String),
    /// Not the base's fault: cancel, a local write error or an unsafe store path.
    Stop(InstallError),
}

impl From<io::Error> for Attempt {
    fn from(error: io::Error) -> Self {
        Self::Stop(InstallError::from(error))
    }
}

/// Feeds the decoder the chunks the network side sends; the end of the channel is the end of
/// the stream.
struct ChannelReader {
    receiver: mpsc::Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    position: usize,
}

impl Read for ChannelReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.position == self.chunk.len() {
            match self.receiver.blocking_recv() {
                Some(chunk) => {
                    self.chunk = chunk;
                    self.position = 0;
                }
                None => return Ok(0),
            }
        }
        let count = buffer.len().min(self.chunk.len() - self.position);
        buffer[..count].copy_from_slice(&self.chunk[self.position..self.position + count]);
        self.position += count;
        Ok(count)
    }
}

/// Decompresses the frame arriving on `receiver` into a new file at `part` ([`decode_stream`]).
fn decode_into(
    receiver: mpsc::Receiver<Vec<u8>>,
    part: PathBuf,
    size: u64,
    sha256: String,
) -> Result<(), Attempt> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)?;
    let mut writer = io::BufWriter::with_capacity(256 * 1024, file);
    let reader = ChannelReader {
        receiver,
        chunk: Vec::new(),
        position: 0,
    };
    decode_stream(reader, &mut writer, size, &sha256)?;
    let file = writer.into_inner().map_err(|e| e.into_error())?;
    file.sync_all()?;
    Ok(())
}

/// Decompresses one zstd frame from `reader` into `writer`, refusing more than `size` bytes, then
/// checks the exact size, the SHA-256 and that nothing follows the frame.
fn decode_stream(
    reader: impl Read,
    writer: &mut impl Write,
    size: u64,
    sha256: &str,
) -> Result<(), Attempt> {
    // The decoder's window never needs to exceed the file it produces: bound it by `size`
    // (1 MiB floor, ruzstd's 128 MiB ceiling), so 4 parallel decodes of small objects cannot
    // claim large windows in the 32-bit launcher. A frame asking for more is refused.
    let window = size.max(1).next_power_of_two().clamp(1 << 20, 128 << 20);
    let mut decoder = StreamingDecoder::new_with_max_window_size(reader, window)
        .map_err(|e| Attempt::Corrupt(format!("not a zstd frame: {e}")))?;
    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut buffer = vec![0u8; 128 * 1024];
    loop {
        let count = decoder
            .read(&mut buffer)
            .map_err(|e| Attempt::Corrupt(format!("the object does not decompress: {e}")))?;
        if count == 0 {
            break;
        }
        written += count as u64;
        if written > size {
            return Err(Attempt::Corrupt(format!(
                "the object decompresses to more than {size} bytes"
            )));
        }
        hasher.update(&buffer[..count]);
        writer.write_all(&buffer[..count])?;
    }
    let mut rest = decoder.into_inner();
    if rest.read(&mut [0u8; 1])? != 0 {
        return Err(Attempt::Corrupt("data follows the zstd frame".into()));
    }
    if written != size {
        return Err(Attempt::Corrupt(format!(
            "the object decompresses to {written} bytes, not {size}"
        )));
    }
    let actual = crate::fsutil::hex_upper(&hasher.finalize());
    if !actual.eq_ignore_ascii_case(sha256) {
        return Err(Attempt::Corrupt(format!(
            "the object's SHA-256 is {actual}, not {sha256}"
        )));
    }
    Ok(())
}

/// One whole object (`v2/objects/<aa>/<sha256>.zst`) decoded in memory exactly as the download
/// admits it (6.2): at most `zsize` bytes, one zstd frame with the same window bound, exactly
/// `size` bytes out with the SHA-256 `sha256` (hex, any case), nothing after the frame. A panic
/// inside the decoder is an error. Returns the file body.
pub fn decode_object(bytes: &[u8], size: u64, zsize: u64, sha256: &str) -> Result<Vec<u8>, String> {
    if bytes.len() as u64 > zsize {
        return Err(format!("the object is larger than its {zsize} bytes"));
    }
    let mut body = Vec::new();
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decode_stream(bytes, &mut body, size, sha256)
    }))
    .map_err(|_| "the zstd decoder failed on the object".to_owned())?;
    match decoded {
        Ok(()) => Ok(body),
        Err(Attempt::Corrupt(detail) | Attempt::Unreachable(detail)) => Err(detail),
        Err(Attempt::Stop(error)) => Err(error.to_string()),
    }
}

/// [`decode_into`], with a panic inside the decoder (ruzstd panics on some malformed frames
/// instead of returning an error) turned into a corrupt object on this base, so the next base is
/// tried and the other downloads go on. The part file is closed by the unwind; the caller deletes
/// it like any failed attempt.
fn decode_caught(
    receiver: mpsc::Receiver<Vec<u8>>,
    part: PathBuf,
    size: u64,
    sha256: String,
) -> Result<(), Attempt> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        #[cfg(test)]
        test_hooks::maybe_panic(&sha256);
        decode_into(receiver, part, size, sha256.clone())
    }))
    .unwrap_or_else(|payload| {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic".into());
        Err(Attempt::Corrupt(format!(
            "the zstd decoder failed on the object: {detail}"
        )))
    })
}

impl V2Client {
    /// Downloads every body of `files` the store lacks (6.2) and admits it. Identical bodies are
    /// fetched once; an empty file needs no object. Free space for the missing bodies is checked
    /// first. The first failure stops the other downloads: an integrity failure when every base
    /// that answered for an object served a wrong one, otherwise unreachable; cancel, local I/O
    /// and unsafe paths stop at once.
    pub async fn fetch_objects(
        &self,
        files: &[FileEntry],
        store: &ObjectStore,
        free_space: &dyn diskspace::FreeSpace,
        cancel: &Cancel,
    ) -> Result<ObjectReport, InstallError> {
        check_cancel(cancel)?;
        let mut report = ObjectReport::default();
        let mut seen = HashSet::new();
        let mut missing = VecDeque::new();
        let mut needed = 0u64;
        for file in files {
            let sha256 = file.sha256.to_ascii_lowercase();
            if !seen.insert(sha256.clone()) {
                continue;
            }
            if file.size == 0 {
                if sha256 != super::store::EMPTY_SHA256 {
                    return Err(InstallError::Integrity(format!(
                        "{:?} is empty but its SHA-256 is {sha256}",
                        file.path
                    )));
                }
                store.admit_empty()?;
                report.reused += 1;
            } else if store.contains(&sha256, file.size)? {
                report.reused += 1;
            } else {
                needed = needed.saturating_add(file.size);
                missing.push_back(file.clone());
            }
        }
        if missing.is_empty() {
            return Ok(report);
        }
        let store_dir = store.dir().to_path_buf();
        super::store::guard(store.data_root(), &store_dir)?;
        fs::create_dir_all(&store_dir)?;
        diskspace::ensure(free_space, &[(store_dir, needed)])
            .map_err(|error| InstallError::DiskFull(error.to_string()))?;

        // Workers stop on the caller's cancel or on another worker's failure.
        let stop = Cancel::new();
        let relay = {
            let (cancel, stop) = (cancel.clone(), stop.clone());
            tokio::spawn(async move {
                cancel.cancelled().await;
                stop.cancel();
            })
        };
        let queue = Arc::new(Mutex::new(missing));
        let mut workers = tokio::task::JoinSet::new();
        for _ in 0..PARALLEL_OBJECTS.min(queue.lock().unwrap().len()) {
            let (client, store, queue, stop) =
                (self.clone(), store.clone(), queue.clone(), stop.clone());
            workers.spawn(async move {
                let mut done = (0usize, 0u64);
                loop {
                    let next = queue.lock().unwrap().pop_front();
                    let Some(file) = next else {
                        return Ok(done);
                    };
                    match client.fetch_object(&file, &store, &stop).await {
                        Ok(bytes) => {
                            done.0 += 1;
                            done.1 += bytes;
                        }
                        Err(error) => {
                            stop.cancel();
                            return Err(error);
                        }
                    }
                }
            });
        }
        let mut failure: Option<InstallError> = None;
        while let Some(joined) = workers.join_next().await {
            match joined {
                Ok(Ok((downloaded, bytes))) => {
                    report.downloaded += downloaded;
                    report.bytes += bytes;
                }
                // A worker stopped by another one's failure reports Cancelled; keep the cause.
                Ok(Err(error)) => {
                    if failure
                        .as_ref()
                        .is_none_or(|f| matches!(f, InstallError::Cancelled))
                    {
                        failure = Some(error);
                    }
                }
                Err(join) => {
                    failure.get_or_insert(InstallError::Io(io::Error::other(join.to_string())));
                }
            }
        }
        relay.abort();
        if cancel.is_cancelled() {
            return Err(InstallError::Cancelled);
        }
        failure.map_or(Ok(report), Err)
    }

    /// One object from the first base that serves it correctly; returns the compressed bytes.
    async fn fetch_object(
        &self,
        file: &FileEntry,
        store: &ObjectStore,
        cancel: &Cancel,
    ) -> Result<u64, InstallError> {
        let sha256 = file.sha256.to_ascii_lowercase();
        let path = format!("v2/objects/{}/{sha256}.zst", &sha256[..2]);
        let mut corrupt: Option<String> = None;
        let mut unreachable = format!("{path}: no content base");
        for base in &self.bases {
            check_cancel(cancel)?;
            let Some(url) = below(base, &path) else {
                continue;
            };
            let part = store.new_part()?;
            let result = self.download(&url, &part, file, &sha256, cancel).await;
            if result.is_err() {
                let _ = super::store::remove_tree(store.data_root(), &part);
            }
            match result {
                Ok(bytes) => {
                    store.admit(VerifiedPart::new(part, &sha256))?;
                    return Ok(bytes);
                }
                Err(Attempt::Corrupt(detail)) => {
                    crate::log::warning(super::AREA, &format!("{url}: {detail}"));
                    corrupt = Some(format!("{url}: {detail}"));
                }
                Err(Attempt::Unreachable(detail)) => unreachable = format!("{url}: {detail}"),
                Err(Attempt::Stop(error)) => return Err(error),
            }
        }
        Err(match corrupt {
            Some(detail) => InstallError::Integrity(detail),
            None => InstallError::Unreachable(unreachable),
        })
    }

    /// One GET of one object into `part`; returns the compressed bytes received.
    async fn download(
        &self,
        url: &Url,
        part: &std::path::Path,
        file: &FileEntry,
        sha256: &str,
        cancel: &Cancel,
    ) -> Result<u64, Attempt> {
        let idle = self.timing.object_idle;
        let send = self.http.get(url.clone()).send();
        let mut response = tokio::select! {
            _ = cancel.cancelled() => return Err(Attempt::Stop(InstallError::Cancelled)),
            sent = tokio::time::timeout(idle, send) => match sent {
                Err(_) => return Err(Attempt::Unreachable(format!("no answer within {idle:?}"))),
                Ok(Err(error)) => return Err(Attempt::Unreachable(error.to_string())),
                Ok(Ok(response)) => response,
            },
        };
        let status = response.status();
        if !status.is_success() {
            return Err(Attempt::Unreachable(if status == StatusCode::NOT_FOUND {
                "HTTP 404".into()
            } else {
                format!("HTTP {status}")
            }));
        }
        if response.content_length().is_some_and(|n| n > file.zsize) {
            return Err(Attempt::Corrupt(format!(
                "the object is larger than its {} bytes",
                file.zsize
            )));
        }
        let (sender, receiver) = mpsc::channel::<Vec<u8>>(8);
        let decoder = {
            let (part, sha256, size) = (part.to_path_buf(), sha256.to_owned(), file.size);
            tokio::task::spawn_blocking(move || decode_caught(receiver, part, size, sha256))
        };
        let mut received = 0u64;
        let streamed: Result<(), Attempt> = loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => break Err(Attempt::Stop(InstallError::Cancelled)),
                next = tokio::time::timeout(idle, response.chunk()) => next,
            };
            let chunk = match next {
                Err(_) => break Err(Attempt::Unreachable(format!("no data within {idle:?}"))),
                Ok(Err(error)) => break Err(Attempt::Unreachable(error.to_string())),
                Ok(Ok(None)) => break Ok(()),
                Ok(Ok(Some(chunk))) => chunk,
            };
            received += chunk.len() as u64;
            if received > file.zsize {
                break Err(Attempt::Corrupt(format!(
                    "the object is larger than its {} bytes",
                    file.zsize
                )));
            }
            if sender.send(chunk.to_vec()).await.is_err() {
                // The decoder stopped; its result says why.
                break Ok(());
            }
        };
        // The end of the channel ends the decoder; wait for it so the part is closed.
        drop(sender);
        let decoded = decoder.await.map_err(|join| {
            if join.is_panic() {
                Attempt::Corrupt("the zstd decoder failed on the object".into())
            } else {
                Attempt::Stop(InstallError::Io(io::Error::other(join.to_string())))
            }
        })?;
        streamed?;
        decoded?;
        Ok(received)
    }
}

/// Tests make the decoder panic for a chosen object a number of times.
#[cfg(test)]
pub(super) mod test_hooks {
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
    };

    fn panics() -> &'static Mutex<HashMap<String, usize>> {
        static PANICS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
        PANICS.get_or_init(Default::default)
    }

    /// The next `times` decodes of `sha256` panic.
    pub fn panic_on(sha256: &str, times: usize) {
        panics()
            .lock()
            .unwrap()
            .insert(sha256.to_ascii_lowercase(), times);
    }

    pub(super) fn maybe_panic(sha256: &str) {
        let fire = {
            let mut panics = panics().lock().unwrap();
            match panics.get_mut(sha256) {
                Some(left) if *left > 0 => {
                    *left -= 1;
                    true
                }
                _ => false,
            }
        };
        if fire {
            panic!("simulated decoder panic");
        }
    }
}
