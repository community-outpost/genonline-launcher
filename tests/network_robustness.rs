//! The game updater on a slow, flaky or half-dead network (audit M3, M4), against a local
//! scripted HTTP server: a CDN or gate that never answers, downloads cut off midway and resumed
//! with `Range`, servers that ignore or garble `Range`, and partial files of another release.
//! Nothing outside a temporary folder is touched and nothing leaves the loopback interface.

use generals_online_prototype::{
    fsutil,
    updater::{
        Cancel, Sources, UpdateClient, UpdateManifest,
        client::{self, Timing},
    },
};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use url::Url;

/// One request as the server saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    path: String,
    range: Option<String>,
}

/// What the server does with a request.
enum Act {
    /// Accepts the request and never answers (a blackholed CDN or API).
    Hang,
    /// Answers; `cut` sends only that many body bytes (Content-Length still names all of them)
    /// and closes the connection.
    Reply {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        cut: Option<usize>,
    },
}

fn ok(body: &[u8]) -> Act {
    Act::Reply {
        status: 200,
        headers: Vec::new(),
        body: body.to_vec(),
        cut: None,
    }
}

fn cut(body: &[u8], at: usize) -> Act {
    Act::Reply {
        status: 200,
        headers: Vec::new(),
        body: body.to_vec(),
        cut: Some(at),
    }
}

fn status(code: u16) -> Act {
    Act::Reply {
        status: code,
        headers: Vec::new(),
        body: Vec::new(),
        cut: None,
    }
}

/// A correct `206` for `range` (`bytes=<start>-`) of `body`.
fn partial_content(body: &[u8], range: &str) -> Act {
    let start: usize = range
        .strip_prefix("bytes=")
        .and_then(|r| r.strip_suffix('-'))
        .and_then(|r| r.parse().ok())
        .expect("an open-ended byte range");
    Act::Reply {
        status: 206,
        headers: vec![(
            "Content-Range".into(),
            format!("bytes {start}-{}/{}", body.len() - 1, body.len()),
        )],
        body: body[start..].to_vec(),
        cut: None,
    }
}

type Handler = dyn Fn(&Seen, usize) -> Act + Send + Sync;

/// A scripted HTTP/1.1 server: `handler` gets each request and how many earlier requests named
/// the same path.
struct Mock {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Mock {
    async fn start(handler: impl Fn(&Seen, usize) -> Act + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let handler: Arc<Handler> = Arc::new(handler);
        let log = seen.clone();
        tokio::spawn(async move {
            let counts: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (handler, log, counts) = (handler.clone(), log.clone(), counts.clone());
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 2048];
                    while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buffer).into_owned();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split(' ').nth(1))
                        .unwrap_or_default()
                        .to_owned();
                    let range = head.lines().find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("range")
                            .then(|| value.trim().to_owned())
                    });
                    let request = Seen { path, range };
                    let index = {
                        let mut counts = counts.lock().unwrap();
                        let count = counts.entry(request.path.clone()).or_default();
                        *count += 1;
                        *count - 1
                    };
                    log.lock().unwrap().push(request.clone());
                    match handler(&request, index) {
                        Act::Hang => {
                            tokio::time::sleep(Duration::from_secs(120)).await;
                            drop(socket);
                        }
                        Act::Reply {
                            status,
                            headers,
                            body,
                            cut,
                        } => {
                            let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
                            for (name, value) in headers {
                                out.push_str(&format!("{name}: {value}\r\n"));
                            }
                            out.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                            let _ = socket.write_all(out.as_bytes()).await;
                            let sent = cut.unwrap_or(body.len()).min(body.len());
                            let _ = socket.write_all(&body[..sent]).await;
                            let _ = socket.flush().await;
                            let _ = socket.shutdown().await;
                        }
                    }
                });
            }
        });
        Self { addr, seen }
    }

    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://{}{path}", self.addr)).unwrap()
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn requests_for(&self, path: &str) -> Vec<Seen> {
        self.seen().into_iter().filter(|s| s.path == path).collect()
    }
}

fn timing() -> Timing {
    Timing {
        manifest_retry: Duration::from_millis(5),
        download_retry: Duration::from_millis(5),
        probe_timeout: Duration::from_secs(2),
        request_timeout: Duration::from_millis(400),
        source_budget: Duration::from_millis(900),
        gate_budget: Duration::from_millis(500),
        idle_timeout: Duration::from_secs(2),
    }
}

fn client(server: &Mock, bases: &[&str]) -> UpdateClient {
    UpdateClient::new(Sources {
        bases: bases.iter().map(|b| server.url(b)).collect(),
        gate_urls: vec![server.url("/gate1"), server.url("/gate2")],
        crc_property: "execrc_60".into(),
    })
    .unwrap()
    .with_timing(timing())
}

fn manifest_json(body: &[u8]) -> String {
    format!(
        r#"{{"version":"1.0.240117","download_url":"https://cdn.example/pkg.zip","size":{},"release_notes":null,"sha256":"{}"}}"#,
        body.len(),
        fsutil::sha256_hex_upper(body)
    )
}

fn manifest(body: &[u8]) -> UpdateManifest {
    UpdateManifest::parse(manifest_json(body).as_bytes()).unwrap()
}

/// Bytes that differ everywhere, so a misplaced resume can never verify by accident.
fn package(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from((i * 31 + usize::from(seed) * 7) % 251).unwrap())
        .collect()
}

fn partial(destination: &Path) -> std::path::PathBuf {
    let mut name = destination.as_os_str().to_owned();
    name.push(".partial");
    name.into()
}

async fn download(
    client: &UpdateClient,
    manifest: &UpdateManifest,
    destination: &Path,
) -> Result<(), generals_online_prototype::updater::UpdateError> {
    // A hung test must fail, not wait forever.
    tokio::time::timeout(
        Duration::from_secs(20),
        client.download(manifest, None, destination, &|_| {}, &Cancel::new()),
    )
    .await
    .expect("the download finishes within its limits")
}

// ---- S1: the update check fits its budget ---------------------------------------------------

#[tokio::test]
async fn a_cdn_that_never_answers_fails_over_to_the_second_within_the_budget() {
    let body = package(1, 10);
    let json = manifest_json(&body);
    let server = Mock::start(move |seen, _| match seen.path.as_str() {
        "/one/manifest.json" => Act::Hang,
        "/two/manifest.json" => ok(json.as_bytes()),
        "/gate1" => ok(br#"{"execrc_60": 5}"#),
        _ => status(404),
    })
    .await;
    let client = client(&server, &["/one/", "/two/"]);
    let started = Instant::now();
    let check = tokio::time::timeout(Duration::from_secs(5), client.fetch_manifest())
        .await
        .expect("the check gives up on the hung CDN")
        .unwrap();
    assert_eq!(check.source.path(), "/two/");
    assert_eq!(check.approved_crc, Some(5));
    // A source that timed out gets no second attempt, and the check stays inside its budget.
    assert_eq!(server.requests_for("/one/manifest.json").len(), 1);
    assert!(
        started.elapsed() < client.check_budget(),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_gate_that_never_answers_keeps_the_loaded_manifest() {
    let body = package(1, 10);
    let json = manifest_json(&body);
    let server = Mock::start(move |seen, _| match seen.path.as_str() {
        "/one/manifest.json" => ok(json.as_bytes()),
        "/gate1" | "/gate2" => Act::Hang,
        _ => status(404),
    })
    .await;
    let client = client(&server, &["/one/"]);
    let started = Instant::now();
    let check = tokio::time::timeout(Duration::from_secs(5), client.fetch_manifest())
        .await
        .expect("the gate has its own budget")
        .unwrap();
    // The same result as an unreachable API: the manifest alone, no approved CRC.
    assert_eq!(check.manifest, manifest(&body));
    assert_eq!(check.approved_crc, None);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn the_check_budget_is_larger_than_the_worst_failover_path() {
    let client = UpdateClient::new(Sources {
        bases: vec![
            Url::parse("https://a.example/").unwrap(),
            Url::parse("https://b.example/").unwrap(),
        ],
        gate_urls: Vec::new(),
        crc_property: "execrc_60".into(),
    })
    .unwrap();
    // Both CDNs time out (each within its source budget), then the gate times out too.
    let worst = client::SOURCE_BUDGET * 2 + client::GATE_BUDGET;
    assert!(client.check_budget() > worst);
    assert_eq!(client.check_budget(), Duration::from_secs(30));
    assert!(client::CONNECT_TIMEOUT < client::REQUEST_TIMEOUT);
    assert!(client::REQUEST_TIMEOUT < client::SOURCE_BUDGET);
}

// ---- S2: downloads resume -------------------------------------------------------------------

#[tokio::test]
async fn an_interrupted_download_resumes_with_range_and_verifies() {
    let body = package(2, 300_000);
    let served = body.clone();
    let server = Mock::start(move |seen, _| match &seen.range {
        None => cut(&served, 100_000),
        Some(range) => partial_content(&served, range),
    })
    .await;
    let client = client(&server, &["/one/"]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("package.zip");
    download(&client, &manifest(&body), &dest).await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), body);
    assert!(!partial(&dest).exists());
    let requests = server.requests_for("/one/pkg.zip");
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].range, None);
    assert_eq!(requests[1].range.as_deref(), Some("bytes=100000-"));
}

#[tokio::test]
async fn a_server_answering_200_to_range_restarts_from_zero_and_verifies() {
    let body = package(3, 200_000);
    let served = body.clone();
    let server = Mock::start(move |_, index| {
        if index == 0 {
            cut(&served, 50_000)
        } else {
            // Ignores Range: the whole file again.
            ok(&served)
        }
    })
    .await;
    let client = client(&server, &["/one/"]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("package.zip");
    download(&client, &manifest(&body), &dest).await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), body);
    let requests = server.requests_for("/one/pkg.zip");
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[1].range.as_deref(), Some("bytes=50000-"));
}

/// A source that refuses the resume request itself (416, a firewall's 403, 501) gets the
/// download from zero instead of the same refused Range on every try (verifier blocker).
#[tokio::test]
async fn a_source_refusing_range_restarts_from_zero_and_verifies() {
    for refusal in [416, 403, 501] {
        let body = package(9, 200_000);
        let served = body.clone();
        let server = Mock::start(move |seen, index| match (&seen.range, index) {
            (None, 0) => cut(&served, 40_000),
            (None, _) => ok(&served),
            (Some(_), _) => status(refusal),
        })
        .await;
        let client = client(&server, &["/one/"]);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("package.zip");
        download(&client, &manifest(&body), &dest).await.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body, "HTTP {refusal}");
        let ranges: Vec<_> = server
            .requests_for("/one/pkg.zip")
            .into_iter()
            .map(|r| r.range)
            .collect();
        assert_eq!(
            ranges,
            [None, Some("bytes=40000-".to_owned()), None],
            "HTTP {refusal}"
        );
        assert!(!partial(&dest).exists());
    }
}

/// A transient server error on a resume request keeps the partial file for the next try.
#[tokio::test]
async fn a_server_error_on_a_resume_request_keeps_the_partial() {
    let body = package(10, 200_000);
    let served = body.clone();
    let server = Mock::start(move |seen, index| match (&seen.range, index) {
        (None, 0) => cut(&served, 40_000),
        (None, _) => ok(&served),
        (Some(_), _) => status(503),
    })
    .await;
    let client = client(&server, &["/one/"]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("package.zip");
    assert!(download(&client, &manifest(&body), &dest).await.is_err());
    assert_eq!(std::fs::metadata(partial(&dest)).unwrap().len(), 40_000);
}

#[tokio::test]
async fn a_mismatching_content_range_restarts_from_zero() {
    let body = package(4, 200_000);
    let served = body.clone();
    let server = Mock::start(move |seen, _| match &seen.range {
        None if !GARBLED.load(Ordering::SeqCst) => {
            GARBLED.store(true, Ordering::SeqCst);
            cut(&served, 60_000)
        }
        None => ok(&served),
        // Starts somewhere else than asked.
        Some(_) => Act::Reply {
            status: 206,
            headers: vec![(
                "Content-Range".into(),
                format!("bytes 10-{}/{}", served.len() - 1, served.len()),
            )],
            body: served[10..].to_vec(),
            cut: None,
        },
    })
    .await;
    static GARBLED: AtomicBool = AtomicBool::new(false);
    let client = client(&server, &["/one/"]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("package.zip");
    download(&client, &manifest(&body), &dest).await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), body);
    let ranges: Vec<_> = server
        .requests_for("/one/pkg.zip")
        .into_iter()
        .map(|s| s.range)
        .collect();
    assert_eq!(ranges, [None, Some("bytes=60000-".to_owned()), None]);
}

#[tokio::test]
async fn a_partial_file_of_another_release_is_not_resumed() {
    let old = package(5, 120_000);
    let new = package(6, 120_000);
    let switched = Arc::new(AtomicBool::new(false));
    let (served_old, served_new, now_new) = (old.clone(), new.clone(), switched.clone());
    let server = Mock::start(move |seen, _| {
        if now_new.load(Ordering::SeqCst) {
            return match &seen.range {
                None => ok(&served_new),
                Some(range) => partial_content(&served_new, range),
            };
        }
        match &seen.range {
            None => cut(&served_old, 40_000),
            Some(_) => status(503),
        }
    })
    .await;
    let client = client(&server, &["/one/"]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("package.zip");
    // The old release never completes: its partial file stays for the next try.
    download(&client, &manifest(&old), &dest).await.unwrap_err();
    assert!(partial(&dest).is_file());
    assert!(!dest.exists());
    // The manifest moved on (same size, another SHA-256): nothing of the old file is reused.
    switched.store(true, Ordering::SeqCst);
    let before = server.seen().len();
    download(&client, &manifest(&new), &dest).await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), new);
    let after: Vec<_> = server.seen()[before..].to_vec();
    assert_eq!(after.len(), 1, "{after:?}");
    assert_eq!(after[0].range, None);
}

#[tokio::test]
async fn a_resumed_file_that_fails_verification_is_downloaded_again_from_zero() {
    let body = package(7, 150_000);
    let served = body.clone();
    let server = Mock::start(move |seen, index| match (index, &seen.range) {
        (0, _) => cut(&served, 70_000),
        // The resumed tail is damaged.
        (_, Some(range)) => {
            let mut damaged = served.clone();
            let last = damaged.len() - 1;
            damaged[last] ^= 0xFF;
            partial_content(&damaged, range)
        }
        (_, None) => ok(&served),
    })
    .await;
    let client = client(&server, &["/one/"]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("package.zip");
    download(&client, &manifest(&body), &dest).await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), body);
    let ranges: Vec<_> = server
        .requests_for("/one/pkg.zip")
        .into_iter()
        .map(|s| s.range)
        .collect();
    assert_eq!(ranges, [None, Some("bytes=70000-".to_owned()), None]);
}

#[tokio::test]
async fn a_download_that_stalls_is_interrupted_by_the_idle_timeout_and_fails_over() {
    let body = package(8, 1_000);
    let served = body.clone();
    let server = Mock::start(move |seen, _| match seen.path.as_str() {
        "/one/pkg.zip" => Act::Hang,
        _ => ok(&served),
    })
    .await;
    let client = client(&server, &["/one/", "/two/"]);
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("package.zip");
    download(&client, &manifest(&body), &dest).await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), body);
    // The CDN order stays: the first source twice, then the second.
    let paths: Vec<_> = server.seen().into_iter().map(|s| s.path).collect();
    assert_eq!(paths, ["/one/pkg.zip", "/one/pkg.zip", "/two/pkg.zip"]);
}
