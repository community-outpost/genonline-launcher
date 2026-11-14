//! The pipe between setup and its elevated helper (`--serve-jobs`, LAUNCHER_LIFECYCLE §1.1).
//!
//! Setup starts the helper copy elevated right after the Install click, before anything is
//! downloaded (one UAC prompt). The helper creates this pipe and waits; setup downloads and
//! verifies what each job needs, stages it at its fixed place below the staging folder and then
//! names the job over the pipe. The helper runs it from that fixed place (verified again) and
//! answers with the job's result.
//!
//! The rules that keep the elevated end safe:
//!
//! - **Name:** `\\.\pipe\GeneralsOnline-setup-<32 hex>`, 128 random bits per install, chosen by
//!   setup and passed to the helper on its command line ([`new_pipe_name`], [`is_pipe_name`]).
//! - **Creation:** `FILE_FLAG_FIRST_PIPE_INSTANCE` (a squatter that created the name first makes
//!   the helper fail closed), `PIPE_REJECT_REMOTE_CLIENTS`, one instance, and a protected DACL
//!   that grants SYSTEM and Administrators full access and the launching user (the SID of the
//!   parent process's token) only read, write and synchronize ([`security_descriptor`]); never
//!   Everyone. A Medium mandatory label lets the non-elevated launcher connect.
//! - **Client:** the helper serves only the process that started it: the connected client's
//!   process id must be the `--parent-pid` the helper holds a handle to (so the id cannot be
//!   reused), and that process's image must have the same bytes as the helper's own exe.
//!   Setup in turn checks that the pipe is served by the helper process it started.
//! - **Messages:** one JSON object per line, at most [`MAX_REQUEST`] bytes, exactly one of
//!   `{"job":"install_runtime"}`, `{"job":"grant_generals_folder_access"}`,
//!   `{"job":"grant_zero_hour_folder_access"}` (the game is in the name, never a path),
//!   `{"job":"install_eac"}`, `{"job":"retire_old_launcher_machine"}` or `{"done":true}`. Unknown
//!   fields (a path, for instance) are refused: the helper never takes a path from the pipe.
//!   Jobs must be known, each once, in the fixed order ([`Order`]). Anything else gets an error
//!   reply and ends the session.
//! - **End:** on `done`, a disconnect, the launcher exiting, or [`IDLE_TIMEOUT`] without a
//!   message. A job whose client is gone is never run.

use crate::updater::helper::{Job, JobResult};
use serde::{Deserialize, Serialize};
use std::{io, path::Path, time::Duration};

/// Every setup pipe name starts with this; the rest is [`TOKEN_HEX`] lowercase hex digits.
pub const PIPE_PREFIX: &str = r"\\.\pipe\GeneralsOnline-setup-";
const TOKEN_HEX: usize = 32;
/// The longest request line the helper reads (the longest valid one is 40 bytes).
pub const MAX_REQUEST: usize = 128;
/// The longest reply line setup reads (a job result with its message).
pub const MAX_REPLY: usize = 8 * 1024;
/// How long the helper waits for setup to connect, and setup for the helper's pipe (the helper
/// copy is a fresh exe that antivirus software may scan before it starts).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
/// How long the helper waits for the next message. Setup downloads a job's files between two
/// messages, so this is generous: 30 minutes, after which the helper ends the session.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a reply may take to be written (the pipe buffer holds it at once in practice).
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// A fresh, unpredictable pipe name for one install.
pub fn new_pipe_name() -> io::Result<String> {
    let bytes = sys::random_bytes::<{ TOKEN_HEX / 2 }>()?;
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{PIPE_PREFIX}{token}"))
}

/// True for names [`new_pipe_name`] makes; the helper refuses every other `--pipe`.
pub fn is_pipe_name(name: &str) -> bool {
    name.strip_prefix(PIPE_PREFIX).is_some_and(|token| {
        token.len() == TOKEN_HEX
            && token
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// The pipe's security descriptor (SDDL): protected DACL, full access for SYSTEM and
/// Administrators, read + write + synchronize (no pipe-instance creation) for `user_sid`, and a
/// Medium no-write-up label. `user_sid` must be a plain string SID (`S-1-…`).
pub fn security_descriptor(user_sid: &str) -> io::Result<String> {
    let plain = user_sid.starts_with("S-1-")
        && user_sid
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'-' || byte == b'S');
    if !plain {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The user's SID is not a plain string SID",
        ));
    }
    // 0x00100083 = SYNCHRONIZE | FILE_READ_ATTRIBUTES | FILE_WRITE_DATA | FILE_READ_DATA.
    Ok(format!(
        "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100083;;;{user_sid})S:(ML;;NW;;;ME)"
    ))
}

/// One message from setup to the helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Run this job from its fixed staged location.
    Job(Job),
    /// No further jobs: the helper exits.
    Done,
}

/// The only shape a request line may have.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestLine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    done: Option<bool>,
}

impl Request {
    /// The request as one line (with its `\n`).
    pub fn to_line(self) -> Vec<u8> {
        let line = match self {
            Request::Job(job) => RequestLine {
                job: Some(job.as_str().to_owned()),
                done: None,
            },
            Request::Done => RequestLine {
                job: None,
                done: Some(true),
            },
        };
        let mut bytes = serde_json::to_vec(&line).unwrap_or_default();
        bytes.push(b'\n');
        bytes
    }
}

/// Parses one request line (without its `\n`). Anything but the shapes of [`Request`] is refused.
pub fn parse_request(line: &[u8]) -> Result<Request, String> {
    if line.len() > MAX_REQUEST {
        return Err("The setup message is too long.".to_owned());
    }
    let parsed: RequestLine = serde_json::from_slice(line)
        .map_err(|error| format!("The setup message is invalid: {error}"))?;
    match parsed {
        RequestLine {
            job: Some(name),
            done: None,
        } => Job::parse(&name)
            .map(Request::Job)
            .ok_or_else(|| format!("Unknown setup job {name:?}")),
        RequestLine {
            job: None,
            done: Some(true),
        } => Ok(Request::Done),
        _ => Err("The setup message must name one job or say done.".to_owned()),
    }
}

/// The jobs of one session: known, each once, in the fixed order (as `--apply-jobs` checks its
/// list).
#[derive(Debug, Default)]
pub struct Order {
    last: Option<Job>,
}

impl Order {
    pub fn admit(&mut self, job: Job) -> Result<(), String> {
        if self.last.is_some_and(|last| job <= last) {
            return Err("The setup jobs must come each once, in the fixed order.".to_owned());
        }
        self.last = Some(job);
        Ok(())
    }
}

/// One answer from the helper: the job's result, or why the session ended.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<JobResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Reply {
    pub fn result(result: JobResult) -> Self {
        Self {
            result: Some(result),
            error: None,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            result: None,
            error: Some(message.into()),
        }
    }

    pub fn to_line(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec(self).unwrap_or_default();
        bytes.push(b'\n');
        bytes
    }
}

/// True when both files exist and hold the same bytes (the client's image against the helper's
/// own exe: the helper is a byte copy of the launcher that started it).
pub fn same_contents(a: &Path, b: &Path) -> bool {
    use sha2::{Digest, Sha256};
    fn digest(path: &Path) -> Option<(u64, Vec<u8>)> {
        let mut file = std::fs::File::open(path).ok()?;
        let length = file.metadata().ok()?.len();
        let mut hasher = Sha256::new();
        io::copy(&mut file, &mut hasher).ok()?;
        Some((length, hasher.finalize().to_vec()))
    }
    let same_length = match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.len() == b.len(),
        _ => false,
    };
    same_length
        && match (digest(a), digest(b)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
}

/// Pulls one complete line (without `\n`) out of `buffer`; `Err` when more than one line arrived
/// at once (setup sends one message and waits for the reply) or the line is too long.
fn take_line(buffer: &mut Vec<u8>, max: usize) -> io::Result<Option<Vec<u8>>> {
    if let Some(end) = buffer.iter().position(|&byte| byte == b'\n') {
        if end + 1 != buffer.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Only one setup message may be sent at a time.",
            ));
        }
        let mut line = std::mem::take(buffer);
        line.truncate(end);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.len() > max {
            return Err(too_long());
        }
        return Ok(Some(line));
    }
    if buffer.len() > max {
        return Err(too_long());
    }
    Ok(None)
}

fn too_long() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "The setup message is too long.")
}

pub use sys::{Client, Process, Server};

#[cfg(windows)]
mod sys {
    use super::{MAX_REPLY, MAX_REQUEST, Reply, Request, WRITE_TIMEOUT, take_line};
    use crate::updater::helper::{Job, JobResult};
    use std::{
        ffi::OsString,
        fs::{File, OpenOptions},
        io::{self, Read, Write},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::PathBuf,
        ptr::{null, null_mut},
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{
            ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA,
            ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GetLastError, HANDLE,
            INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
        },
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
            SECURITY_IDENTIFICATION, WriteFile,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
                GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_BYTE, PIPE_WAIT, PeekNamedPipe,
            },
            Threading::{
                CreateEventW, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
                ResetEvent, WaitForMultipleObjects, WaitForSingleObject,
            },
        },
    };

    /// What setup's end of the pipe may do: read, write, read attributes (to ask for the server's
    /// process id) and synchronize. Nothing else is granted to the user (`security_descriptor`).
    const CLIENT_ACCESS: u32 = 0x0010_0083;

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn last_error() -> io::Error {
        io::Error::last_os_error()
    }

    fn millis(timeout: Duration) -> u32 {
        // INFINITE (u32::MAX) is never passed.
        u32::try_from(timeout.as_millis()).map_or(u32::MAX - 1, |ms| ms.min(u32::MAX - 1))
    }

    pub fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
        let mut bytes = [0u8; N];
        // SAFETY: the buffer is valid for N bytes; the system-preferred RNG needs no handle.
        let status = unsafe {
            BCryptGenRandom(
                null_mut(),
                bytes.as_mut_ptr(),
                u32::try_from(N).unwrap_or(0),
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status < 0 {
            return Err(io::Error::other(format!(
                "No random bytes for the setup pipe (status {status:#x})"
            )));
        }
        Ok(bytes)
    }

    /// A process the helper holds open: the launcher that started it. Holding the handle keeps
    /// its process id from being reused while the helper runs.
    pub struct Process {
        handle: OwnedHandle,
        pid: u32,
    }

    impl Process {
        pub fn open(pid: u32) -> io::Result<Self> {
            // SAFETY: the returned handle is checked and owned exactly once.
            let handle = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    0,
                    pid,
                )
            };
            if handle.is_null() {
                return Err(last_error());
            }
            Ok(Self {
                // SAFETY: a valid process handle that nothing else owns.
                handle: unsafe { OwnedHandle::from_raw_handle(handle) },
                pid,
            })
        }

        pub fn pid(&self) -> u32 {
            self.pid
        }

        fn raw(&self) -> HANDLE {
            self.handle.as_raw_handle()
        }

        pub fn has_exited(&self) -> bool {
            // SAFETY: a valid process handle with SYNCHRONIZE.
            unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 }
        }

        /// The process's user as a string SID (`S-1-5-21-…`).
        pub fn user_sid(&self) -> io::Result<String> {
            let mut token: HANDLE = null_mut();
            // SAFETY: valid handles and out-pointers; the token is owned once, the TOKEN_USER
            // buffer is 8-byte aligned and as large as the system asked for, and the SID string
            // is freed with LocalFree after copying it.
            unsafe {
                if OpenProcessToken(self.raw(), TOKEN_QUERY, &mut token) == 0 {
                    return Err(last_error());
                }
                let token = OwnedHandle::from_raw_handle(token);
                let mut size = 0u32;
                GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size);
                if size == 0 {
                    return Err(last_error());
                }
                let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
                if GetTokenInformation(
                    token.as_raw_handle(),
                    TokenUser,
                    buffer.as_mut_ptr().cast(),
                    size,
                    &mut size,
                ) == 0
                {
                    return Err(last_error());
                }
                let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
                let mut text: *mut u16 = null_mut();
                if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
                    return Err(last_error());
                }
                let mut length = 0;
                while *text.add(length) != 0 {
                    length += 1;
                }
                let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
                LocalFree(text.cast());
                Ok(sid)
            }
        }

        /// The full path of the process's exe.
        pub fn image(&self) -> io::Result<PathBuf> {
            let mut buffer = vec![0u16; 32 * 1024];
            let mut size = u32::try_from(buffer.len()).unwrap_or(0);
            // SAFETY: the buffer holds `size` characters; the call writes at most that many.
            if unsafe {
                QueryFullProcessImageNameW(
                    self.raw(),
                    PROCESS_NAME_WIN32,
                    buffer.as_mut_ptr(),
                    &mut size,
                )
            } == 0
            {
                return Err(last_error());
            }
            buffer.truncate(size as usize);
            Ok(OsString::from_wide(&buffer).into())
        }
    }

    /// The helper's end of the pipe (overlapped, so every wait has a timeout).
    pub struct Server {
        pipe: OwnedHandle,
        event: OwnedHandle,
    }

    impl Server {
        /// Creates the only instance of `name` for `user_sid`. Fails when the name already exists.
        pub fn create(name: &str, user_sid: &str) -> io::Result<Self> {
            let sddl = wide(&super::security_descriptor(user_sid)?);
            let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
            // SAFETY: NUL-terminated SDDL; the descriptor is freed with LocalFree after the pipe
            // was created (the pipe keeps its own copy); handles are checked and owned once.
            unsafe {
                if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    null_mut(),
                ) == 0
                {
                    return Err(last_error());
                }
                let attributes = SECURITY_ATTRIBUTES {
                    nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
                    lpSecurityDescriptor: descriptor,
                    bInheritHandle: 0,
                };
                let name = wide(name);
                let pipe = CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    4096,
                    4096,
                    0,
                    &attributes,
                );
                let created = last_error();
                LocalFree(descriptor);
                if pipe == INVALID_HANDLE_VALUE || pipe.is_null() {
                    return Err(created);
                }
                let pipe = OwnedHandle::from_raw_handle(pipe);
                let event = CreateEventW(null(), 1, 0, null());
                if event.is_null() {
                    return Err(last_error());
                }
                Ok(Self {
                    pipe,
                    event: OwnedHandle::from_raw_handle(event),
                })
            }
        }

        fn raw(&self) -> HANDLE {
            self.pipe.as_raw_handle()
        }

        fn overlapped(&self) -> OVERLAPPED {
            // SAFETY: a zeroed OVERLAPPED is valid; the event is a valid manual-reset event.
            unsafe {
                ResetEvent(self.event.as_raw_handle());
                let mut overlapped: OVERLAPPED = std::mem::zeroed();
                overlapped.hEvent = self.event.as_raw_handle();
                overlapped
            }
        }

        /// Finishes an overlapped operation started with `started` (its return value): waits up
        /// to `timeout`, or until `parent` exits, and cancels the operation otherwise.
        fn finish(
            &self,
            overlapped: &mut OVERLAPPED,
            started: i32,
            timeout: Duration,
            parent: Option<&Process>,
        ) -> io::Result<u32> {
            // SAFETY: `overlapped` (and the buffer of the operation, owned by the caller) lives
            // until the operation completed: after a cancel the result is waited for.
            unsafe {
                if started == 0 {
                    let error = GetLastError();
                    if error != ERROR_IO_PENDING {
                        return Err(io::Error::from_raw_os_error(error as i32));
                    }
                    let mut handles = vec![self.event.as_raw_handle()];
                    if let Some(parent) = parent {
                        handles.push(parent.raw());
                    }
                    let waited = WaitForMultipleObjects(
                        u32::try_from(handles.len()).unwrap_or(1),
                        handles.as_ptr(),
                        0,
                        millis(timeout),
                    );
                    if waited != WAIT_OBJECT_0 {
                        CancelIoEx(self.raw(), overlapped);
                        let mut ignored = 0;
                        GetOverlappedResult(self.raw(), overlapped, &mut ignored, 1);
                        return Err(if waited == WAIT_OBJECT_0 + 1 {
                            io::Error::new(io::ErrorKind::BrokenPipe, "The launcher exited.")
                        } else {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "The launcher did not answer in time.",
                            )
                        });
                    }
                }
                let mut transferred = 0;
                if GetOverlappedResult(self.raw(), overlapped, &mut transferred, 1) == 0 {
                    return Err(last_error());
                }
                Ok(transferred)
            }
        }

        /// Waits up to `timeout` for a client (or until `parent` exits).
        pub fn accept(&self, timeout: Duration, parent: &Process) -> io::Result<()> {
            let mut overlapped = self.overlapped();
            // SAFETY: valid pipe handle; `overlapped` stays in place until `finish` returns.
            let started = unsafe { ConnectNamedPipe(self.raw(), &mut overlapped) };
            if started == 0 && unsafe { GetLastError() } == ERROR_PIPE_CONNECTED {
                return Ok(());
            }
            self.finish(&mut overlapped, started, timeout, Some(parent))
                .map(drop)
        }

        /// The process id of the connected client.
        pub fn client_pid(&self) -> io::Result<u32> {
            let mut pid = 0;
            // SAFETY: valid pipe handle and out-pointer.
            if unsafe { GetNamedPipeClientProcessId(self.raw(), &mut pid) } == 0 {
                return Err(last_error());
            }
            Ok(pid)
        }

        /// The next request line (without `\n`); `None` when the client disconnected. Waits up to
        /// `timeout` for the whole line, or until `parent` exits.
        pub fn read_line(
            &self,
            timeout: Duration,
            parent: &Process,
        ) -> io::Result<Option<Vec<u8>>> {
            let deadline = Instant::now() + timeout;
            let mut line = Vec::new();
            loop {
                if let Some(complete) = take_line(&mut line, MAX_REQUEST)? {
                    return Ok(Some(complete));
                }
                let mut buffer = [0u8; 256];
                let mut overlapped = self.overlapped();
                // SAFETY: the buffer and `overlapped` outlive the operation (`finish` waits).
                let started = unsafe {
                    ReadFile(
                        self.raw(),
                        buffer.as_mut_ptr(),
                        u32::try_from(buffer.len()).unwrap_or(0),
                        null_mut(),
                        &mut overlapped,
                    )
                };
                let left = deadline.saturating_duration_since(Instant::now());
                match self.finish(&mut overlapped, started, left, Some(parent)) {
                    Ok(read) => line.extend_from_slice(&buffer[..read as usize]),
                    Err(error) if is_disconnect(&error) => {
                        return if line.is_empty() {
                            Ok(None)
                        } else {
                            Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "The launcher disconnected in the middle of a message.",
                            ))
                        };
                    }
                    Err(error) => return Err(error),
                }
            }
        }

        /// Writes one reply line.
        pub fn write_line(&self, line: &[u8]) -> io::Result<()> {
            let mut overlapped = self.overlapped();
            // SAFETY: `line` and `overlapped` outlive the operation (`finish` waits).
            let started = unsafe {
                WriteFile(
                    self.raw(),
                    line.as_ptr(),
                    u32::try_from(line.len()).unwrap_or(0),
                    null_mut(),
                    &mut overlapped,
                )
            };
            let written = self.finish(&mut overlapped, started, WRITE_TIMEOUT, None)?;
            if written as usize != line.len() {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "The reply was not written completely.",
                ));
            }
            Ok(())
        }

        /// False once the client closed its end.
        pub fn is_connected(&self) -> bool {
            let mut available = 0u32;
            // SAFETY: valid pipe handle; no buffer is read.
            unsafe {
                PeekNamedPipe(
                    self.raw(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                ) != 0
            }
        }
    }

    fn is_disconnect(error: &io::Error) -> bool {
        error.raw_os_error().is_some_and(|code| {
            [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, ERROR_NO_DATA]
                .iter()
                .any(|&known| code == known as i32)
        })
    }

    /// Setup's end of the pipe.
    pub struct Client {
        file: File,
    }

    impl Client {
        /// Connects to `name` once the helper created it, checks that the pipe is served by the
        /// process `server_pid` and gives up after `timeout` or as soon as `alive` says the helper
        /// exited.
        pub fn connect(
            name: &str,
            server_pid: u32,
            timeout: Duration,
            alive: &dyn Fn() -> bool,
        ) -> io::Result<Self> {
            let deadline = Instant::now() + timeout;
            loop {
                let opened = OpenOptions::new()
                    .access_mode(CLIENT_ACCESS)
                    // The helper may only identify setup, never act as it.
                    .security_qos_flags(SECURITY_IDENTIFICATION)
                    .open(name);
                match opened {
                    Ok(file) => {
                        let mut pid = 0;
                        // SAFETY: valid pipe handle and out-pointer.
                        if unsafe { GetNamedPipeServerProcessId(file.as_raw_handle(), &mut pid) }
                            == 0
                        {
                            return Err(last_error());
                        }
                        if pid != server_pid {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "The setup pipe is not served by the setup helper.",
                            ));
                        }
                        return Ok(Self { file });
                    }
                    Err(error)
                        if error.raw_os_error().is_some_and(|code| {
                            code == ERROR_FILE_NOT_FOUND as i32 || code == ERROR_PIPE_BUSY as i32
                        }) =>
                    {
                        if !alive() {
                            return Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "The setup helper exited before it was ready.",
                            ));
                        }
                        if Instant::now() >= deadline {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "The setup helper did not get ready in time.",
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(error) => return Err(error),
                }
            }
        }

        /// Sends raw bytes (tests send malformed messages with it).
        pub fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.file.write_all(bytes)
        }

        /// The next reply; `None` when the helper closed the pipe.
        pub fn reply(&mut self) -> io::Result<Option<Reply>> {
            let mut line = Vec::new();
            loop {
                if let Some(complete) = take_line(&mut line, MAX_REPLY)? {
                    return serde_json::from_slice(&complete)
                        .map(Some)
                        .map_err(|error| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("The setup helper's answer is invalid: {error}"),
                            )
                        });
                }
                let mut buffer = [0u8; 1024];
                match self.file.read(&mut buffer) {
                    Ok(0) => return Ok(None),
                    Ok(read) => line.extend_from_slice(&buffer[..read]),
                    Err(error) if is_disconnect(&error) => return Ok(None),
                    Err(error) => return Err(error),
                }
            }
        }

        /// Asks the helper to run `job` and waits for its result. `Err` means the session is over
        /// (the helper refused, exited or closed the pipe).
        pub fn run(&mut self, job: Job) -> io::Result<JobResult> {
            self.send(&Request::Job(job).to_line())?;
            let reply = self.reply()?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "The setup helper closed the connection.",
                )
            })?;
            if let Some(error) = reply.error {
                return Err(io::Error::other(error));
            }
            match reply.result {
                Some(result) if result.job == job => Ok(result),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "The setup helper answered for another job.",
                )),
            }
        }

        /// Tells the helper that no further job follows.
        pub fn done(&mut self) -> io::Result<()> {
            self.send(&Request::Done.to_line())
        }
    }
}

#[cfg(not(windows))]
mod sys {
    use super::Reply;
    use crate::updater::helper::{Job, JobResult};
    use std::{io, path::PathBuf, time::Duration};

    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "The setup pipe is only available on Windows",
        )
    }

    pub fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
        Err(unsupported())
    }

    pub struct Process;

    impl Process {
        pub fn open(_pid: u32) -> io::Result<Self> {
            Err(unsupported())
        }
        pub fn pid(&self) -> u32 {
            0
        }
        pub fn has_exited(&self) -> bool {
            true
        }
        pub fn user_sid(&self) -> io::Result<String> {
            Err(unsupported())
        }
        pub fn image(&self) -> io::Result<PathBuf> {
            Err(unsupported())
        }
    }

    pub struct Server;

    impl Server {
        pub fn create(_name: &str, _user_sid: &str) -> io::Result<Self> {
            Err(unsupported())
        }
        pub fn accept(&self, _timeout: Duration, _parent: &Process) -> io::Result<()> {
            Err(unsupported())
        }
        pub fn client_pid(&self) -> io::Result<u32> {
            Err(unsupported())
        }
        pub fn read_line(
            &self,
            _timeout: Duration,
            _parent: &Process,
        ) -> io::Result<Option<Vec<u8>>> {
            Err(unsupported())
        }
        pub fn write_line(&self, _line: &[u8]) -> io::Result<()> {
            Err(unsupported())
        }
        pub fn is_connected(&self) -> bool {
            false
        }
    }

    pub struct Client;

    impl Client {
        pub fn connect(
            _name: &str,
            _server_pid: u32,
            _timeout: Duration,
            _alive: &dyn Fn() -> bool,
        ) -> io::Result<Self> {
            Err(unsupported())
        }
        pub fn send(&mut self, _bytes: &[u8]) -> io::Result<()> {
            Err(unsupported())
        }
        pub fn reply(&mut self) -> io::Result<Option<Reply>> {
            Err(unsupported())
        }
        pub fn run(&mut self, _job: Job) -> io::Result<JobResult> {
            Err(unsupported())
        }
        pub fn done(&mut self) -> io::Result<()> {
            Err(unsupported())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_names_are_random_and_strictly_shaped() {
        let a = new_pipe_name().unwrap();
        let b = new_pipe_name().unwrap();
        assert_ne!(a, b);
        assert!(is_pipe_name(&a) && is_pipe_name(&b), "{a}");
        for bad in [
            "",
            r"\\.\pipe\GeneralsOnline-setup-",
            r"\\.\pipe\GeneralsOnline-setup-0123456789abcdef0123456789ABCDEF",
            r"\\.\pipe\GeneralsOnline-setup-0123456789abcdef0123456789abcde",
            r"\\.\pipe\GeneralsOnline-setup-0123456789abcdef0123456789abcdef0",
            r"\\server\pipe\GeneralsOnline-setup-0123456789abcdef0123456789abcdef",
            r"\\.\pipe\GeneralsOnline-setup-0123456789abcdef0123456789abcde\",
            r"C:\Users\A\evil.exe",
        ] {
            assert!(!is_pipe_name(bad), "{bad}");
        }
        assert!(is_pipe_name(
            r"\\.\pipe\GeneralsOnline-setup-0123456789abcdef0123456789abcdef"
        ));
    }

    #[test]
    fn the_pipe_admits_only_system_administrators_and_the_launching_user() {
        let sddl = security_descriptor("S-1-5-21-1-2-3-1001").unwrap();
        assert_eq!(
            sddl,
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100083;;;S-1-5-21-1-2-3-1001)S:(ML;;NW;;;ME)"
        );
        // Never Everyone, authenticated users or the Users group.
        for broad in ["WD", "AU", "BU", "S-1-1-0"] {
            assert!(!sddl.contains(&format!(";;;{broad})")), "{broad}");
        }
        // A SID that is not a plain string SID could add ACEs: refused.
        for bad in ["", "WD", "S-1-5-21-1)(A;;GA;;;WD", "S-1-5-21 1"] {
            assert!(security_descriptor(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn requests_round_trip_and_nothing_else_is_accepted() {
        for request in [
            Request::Job(Job::InstallRuntime),
            Request::Job(Job::InstallEac),
            Request::Job(Job::RetireOldLauncherMachine),
            Request::Done,
        ] {
            let line = request.to_line();
            assert_eq!(line.last(), Some(&b'\n'));
            assert_eq!(parse_request(&line[..line.len() - 1]), Ok(request));
        }
        assert_eq!(
            Request::Job(Job::InstallEac).to_line(),
            b"{\"job\":\"install_eac\"}\n"
        );
        assert_eq!(Request::Done.to_line(), b"{\"done\":true}\n");
        let long = format!(r#"{{"job":"install_eac"{}}}"#, " ".repeat(MAX_REQUEST));
        for bad in [
            "",
            "not json",
            "[]",
            "{}",
            r#"{"job":"apply_update"}"#,
            r#"{"job":"Install_Runtime"}"#,
            r#"{"job":"install_eac","path":"C:\\evil.exe"}"#,
            r#"{"job":"install_eac","staging":"C:\\Users\\A"}"#,
            r#"{"path":"C:\\evil.exe"}"#,
            r#"{"job":"install_eac","done":true}"#,
            r#"{"done":false}"#,
            r#"{"done":"true"}"#,
            r#"{"job":"install_eac","job":"install_runtime"}"#,
            r#"{"job":{"install_eac":"C:\\evil.exe"}}"#,
            r#"{"job":["install_eac"]}"#,
            long.as_str(),
        ] {
            assert!(parse_request(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(parse_request(&[0xff, 0xfe, b'{', b'}']).is_err());
    }

    #[test]
    fn jobs_are_admitted_each_once_in_the_fixed_order() {
        let mut order = Order::default();
        assert!(order.admit(Job::InstallRuntime).is_ok());
        assert!(order.admit(Job::InstallRuntime).is_err());
        assert!(order.admit(Job::RetireOldLauncherMachine).is_ok());
        assert!(order.admit(Job::InstallEac).is_err());
        let mut order = Order::default();
        assert!(order.admit(Job::InstallEac).is_ok());
        assert!(order.admit(Job::InstallRuntime).is_err());
    }

    /// S17: the folder access job is a bare name over the pipe; a path (or any other field) with
    /// it is refused, and it is admitted only after the runtime and before Easy Anti-Cheat.
    #[test]
    fn the_folder_access_job_carries_no_path_and_has_its_place() {
        let line = Request::Job(Job::GrantZeroHourFolderAccess).to_line();
        assert_eq!(line, b"{\"job\":\"grant_zero_hour_folder_access\"}\n");
        assert!(line.len() <= MAX_REQUEST);
        assert_eq!(
            parse_request(&line[..line.len() - 1]),
            Ok(Request::Job(Job::GrantZeroHourFolderAccess))
        );
        for bad in [
            r#"{"job":"grant_zero_hour_folder_access","path":"C:\\Games\\Zero Hour"}"#,
            r#"{"job":"grant_zero_hour_folder_access","folders":["C:\\Windows"]}"#,
            r#"{"job":{"grant_zero_hour_folder_access":"C:\\Games"}}"#,
            r#"{"job":"grant_game_folder_access C:\\Games"}"#,
            r#"{"job":"Grant_Game_Folder_Access"}"#,
            r#"{"job":"grant_game_folder_access"}"#,
            r#"{"job":"grant_zero_hour_folder_access","games":["generals"]}"#,
            r#"{"job":["grant_generals_folder_access","grant_zero_hour_folder_access"]}"#,
        ] {
            assert!(parse_request(bad.as_bytes()).is_err(), "{bad}");
        }
        let generals = Request::Job(Job::GrantGeneralsFolderAccess).to_line();
        assert_eq!(
            generals,
            b"{\"job\":\"grant_generals_folder_access\"}
"
        );
        assert!(generals.len() <= MAX_REQUEST);
        let mut order = Order::default();
        assert!(order.admit(Job::InstallRuntime).is_ok());
        assert!(order.admit(Job::GrantGeneralsFolderAccess).is_ok());
        assert!(order.admit(Job::GrantGeneralsFolderAccess).is_err());
        assert!(order.admit(Job::GrantZeroHourFolderAccess).is_ok());
        assert!(order.admit(Job::GrantZeroHourFolderAccess).is_err());
        assert!(order.admit(Job::InstallEac).is_ok());
        let mut order = Order::default();
        assert!(order.admit(Job::InstallEac).is_ok());
        assert!(order.admit(Job::GrantZeroHourFolderAccess).is_err());
    }

    #[test]
    fn lines_are_split_strictly() {
        let mut buffer = b"{\"done\":true}".to_vec();
        assert!(take_line(&mut buffer, MAX_REQUEST).unwrap().is_none());
        buffer.extend_from_slice(b"\r\n");
        assert_eq!(
            take_line(&mut buffer, MAX_REQUEST).unwrap().unwrap(),
            b"{\"done\":true}"
        );
        assert!(buffer.is_empty());
        let mut two = b"{\"done\":true}\n{\"done\":true}\n".to_vec();
        assert!(take_line(&mut two, MAX_REQUEST).is_err());
        let mut long = vec![b'x'; MAX_REQUEST + 1];
        assert!(take_line(&mut long, MAX_REQUEST).is_err());
    }

    #[test]
    fn same_contents_compares_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            dir.path().join("a.exe"),
            dir.path().join("b.exe"),
            dir.path().join("c.exe"),
        );
        std::fs::write(&a, b"launcher bytes").unwrap();
        std::fs::write(&b, b"launcher bytes").unwrap();
        std::fs::write(&c, b"launcher bytez").unwrap();
        assert!(same_contents(&a, &b));
        assert!(!same_contents(&a, &c));
        assert!(!same_contents(&a, &dir.path().join("missing.exe")));
    }

    #[cfg(windows)]
    mod pipe {
        use super::super::*;
        use crate::updater::helper::{Job, JobResult};
        use std::time::Duration;

        fn own() -> (Process, String) {
            let me = Process::open(std::process::id()).unwrap();
            let sid = me.user_sid().unwrap();
            (me, sid)
        }

        #[test]
        fn the_process_of_the_launcher_is_known_by_user_and_image() {
            let (me, sid) = own();
            assert!(sid.starts_with("S-1-"), "{sid}");
            assert_eq!(me.pid(), std::process::id());
            assert!(!me.has_exited());
            let image = me.image().unwrap();
            assert!(same_contents(&image, &std::env::current_exe().unwrap()));
        }

        /// A squatter that created the name first: the helper's create fails (fail closed).
        #[test]
        fn a_squatted_pipe_name_fails_closed() {
            let (_, sid) = own();
            let name = new_pipe_name().unwrap();
            let squatter = Server::create(&name, &sid).unwrap();
            assert!(Server::create(&name, &sid).is_err());
            drop(squatter);
            assert!(Server::create(&name, &sid).is_ok());
        }

        #[test]
        fn a_job_and_its_result_cross_the_pipe() {
            let (me, sid) = own();
            let name = new_pipe_name().unwrap();
            let server = Server::create(&name, &sid).unwrap();
            std::thread::scope(|scope| {
                let helper = scope.spawn(|| {
                    server.accept(Duration::from_secs(10), &me).unwrap();
                    assert_eq!(server.client_pid().unwrap(), std::process::id());
                    let line = server
                        .read_line(Duration::from_secs(10), &me)
                        .unwrap()
                        .unwrap();
                    assert_eq!(parse_request(&line), Ok(Request::Job(Job::InstallEac)));
                    server
                        .write_line(
                            &Reply::result(JobResult {
                                job: Job::InstallEac,
                                ok: true,
                                restart_required: true,
                                message: None,
                                folders: Vec::new(),
                            })
                            .to_line(),
                        )
                        .unwrap();
                    let line = server.read_line(Duration::from_secs(10), &me).unwrap();
                    assert_eq!(parse_request(&line.unwrap()), Ok(Request::Done));
                    assert_eq!(
                        server.read_line(Duration::from_secs(10), &me).unwrap(),
                        None
                    );
                });
                let mut client =
                    Client::connect(&name, std::process::id(), Duration::from_secs(10), &|| true)
                        .unwrap();
                let result = client.run(Job::InstallEac).unwrap();
                assert!(result.ok && result.restart_required);
                client.done().unwrap();
                drop(client);
                helper.join().unwrap();
            });
        }

        /// Setup refuses a pipe that another process serves.
        #[test]
        fn setup_talks_only_to_the_helper_it_started() {
            let (_, sid) = own();
            let name = new_pipe_name().unwrap();
            let _server = Server::create(&name, &sid).unwrap();
            let error = Client::connect(
                &name,
                std::process::id() + 4,
                Duration::from_secs(5),
                &|| true,
            )
            .err()
            .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            // A helper that exited before creating its pipe ends the wait at once.
            let error = Client::connect(
                &new_pipe_name().unwrap(),
                1,
                Duration::from_secs(60),
                &|| false,
            )
            .err()
            .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        }

        #[test]
        fn the_helper_waits_for_a_client_and_a_message_only_so_long() {
            let (me, sid) = own();
            let server = Server::create(&new_pipe_name().unwrap(), &sid).unwrap();
            let error = server.accept(Duration::from_millis(100), &me).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        }
    }
}
