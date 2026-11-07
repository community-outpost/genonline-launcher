//! The self-update's trust rules against a local scripted HTTP server: signature, size caps,
//! redirects and the binding of the offered version to the signed Setup.
//!
//! The built `GenOnlineLauncher.exe` stands in for Setup: it is a PE file whose version resource carries the
//! package version (stamped by `build.rs`, like NSIS stamps the real Setup), so
//! `selfupdate::setup_version` can be exercised on real bytes. Signatures come from a throwaway key
//! pair generated per test (`minisign`), formatted like `cargo packager signer`.

use base64::Engine;
use generals_online_prototype::selfupdate::{
    self, SelfUpdateClient, SelfUpdateConfig, SelfUpdateError, Version,
};
use std::{
    io::{Cursor, Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{Arc, Mutex},
    thread,
};
use url::Url;

/// What the scripted server answers for one path.
#[derive(Clone)]
enum Reply {
    /// 200 with a Content-Length.
    Body(Vec<u8>),
    /// 200 announcing `length` bytes and sending none (the client must refuse before reading).
    AnnounceOnly(u64),
    /// 200 without Content-Length: `count` bytes, then the connection closes.
    Stream(usize),
    /// 302 to `location`.
    Redirect(String),
}

struct Server {
    addr: SocketAddr,
    routes: Arc<Mutex<Vec<(String, Reply)>>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: Arc<Mutex<Vec<(String, Reply)>>> = Arc::default();
        let shared = routes.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let routes = shared.clone();
                thread::spawn(move || handle(stream, &routes));
            }
        });
        Self { addr, routes }
    }

    fn route(&self, path: &str, reply: Reply) {
        let mut routes = self.routes.lock().unwrap();
        routes.retain(|(p, _)| p != path);
        routes.push((path.to_owned(), reply));
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

fn handle(mut stream: std::net::TcpStream, routes: &Mutex<Vec<(String, Reply)>>) {
    let mut request = Vec::new();
    let mut byte = [0u8; 1];
    while !request.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).unwrap_or(0) == 0 {
            return;
        }
        request.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&request).into_owned();
    let path = text.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let reply = routes
        .lock()
        .unwrap()
        .iter()
        .find(|(p, _)| *p == path)
        .map(|(_, r)| r.clone());
    let _ = match reply {
        None => stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        Some(Reply::Body(body)) => stream
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .as_bytes(),
            )
            .and_then(|()| stream.write_all(&body)),
        Some(Reply::AnnounceOnly(length)) => stream.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        ),
        Some(Reply::Stream(count)) => stream
            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
            .and_then(|()| {
                let chunk = [b'x'; 4096];
                let mut left = count;
                while left > 0 {
                    let n = left.min(chunk.len());
                    stream.write_all(&chunk[..n])?;
                    left -= n;
                }
                Ok(())
            }),
        Some(Reply::Redirect(location)) => stream.write_all(
            format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        ),
    };
}

fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

struct TestKey {
    public: String,
    secret: minisign::SecretKey,
    pk: minisign::PublicKey,
}

impl TestKey {
    fn generate() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        Self {
            public: b64(&pair.pk.to_box().unwrap().to_string()),
            secret: pair.sk,
            pk: pair.pk,
        }
    }

    fn sign(&self, data: &[u8]) -> String {
        let signature = minisign::sign(
            Some(&self.pk),
            &self.secret,
            Cursor::new(data),
            Some("test"),
            Some("signature from a throwaway test key"),
        )
        .unwrap();
        b64(&signature.to_string())
    }
}

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

/// The Setup stand-in and its package version.
fn setup_bytes() -> Vec<u8> {
    std::fs::read(env!("CARGO_BIN_EXE_GenOnlineLauncher")).expect("the built GenOnlineLauncher.exe")
}

fn manifest(offered: &str, setup_url: &str, signature: &str) -> String {
    serde_json::json!({
        "version": offered,
        "notes": "test",
        "pub_date": "2026-10-29T12:00:00Z",
        // As the release scripts publish it: the 32-bit launcher reads windows-i686, launchers
        // installed before the switch to 32-bit read windows-x86_64; both get the same Setup.
        "platforms": {
            "windows-i686": { "url": setup_url, "signature": signature, "format": "nsis" },
            "windows-x86_64": { "url": setup_url, "signature": signature, "format": "nsis" }
        }
    })
    .to_string()
}

fn client(server: &Server, key: &TestKey, max_setup_bytes: u64) -> SelfUpdateClient {
    SelfUpdateClient::new(SelfUpdateConfig {
        enabled: true,
        source: Url::parse(&server.url("/launcher/installer-release.json")).unwrap(),
        public_key: key.public.clone(),
        allow_http: true,
        max_setup_bytes,
    })
}

const SETUP_PATH: &str = "/launcher/GeneralsOnlineSetup.exe";

/// Serves a manifest offering `offered` for `payload` signed with `signature`.
fn serve(server: &Server, offered: &str, signature: &str, payload: Reply) {
    server.route(
        "/launcher/installer-release.json",
        Reply::Body(manifest(offered, &server.url(SETUP_PATH), signature).into_bytes()),
    );
    server.route(SETUP_PATH, payload);
}

fn download(client: &SelfUpdateClient, running: &str) -> Result<Vec<u8>, SelfUpdateError> {
    let release = client
        .check(version(running))?
        .expect("the manifest offers a newer version");
    client.download(&release, version(running), &|_, _| {}, || {})
}

#[test]
fn the_stand_in_setup_carries_the_package_version() {
    assert_eq!(
        selfupdate::setup_version(&setup_bytes()).unwrap(),
        selfupdate::running_version()
    );
}

#[test]
fn a_signed_setup_with_the_offered_version_is_accepted() {
    let (key, payload, server) = (TestKey::generate(), setup_bytes(), Server::start());
    let package = selfupdate::running_version().short();
    serve(
        &server,
        &package,
        &key.sign(&payload),
        Reply::Body(payload.clone()),
    );
    // Running one patch level below the package version.
    let running = Version([1, 0, 12, 0]);
    let client = client(&server, &key, payload.len() as u64);
    let release = client.check(running).unwrap().expect("offered");
    assert_eq!(release.notes.as_deref(), Some("test"));
    let last = Mutex::new((0, 0));
    let bytes = client
        .download(
            &release,
            running,
            &|r, t| *last.lock().unwrap() = (r, t),
            || {},
        )
        .unwrap();
    assert_eq!(bytes, payload);
    assert_eq!(
        *last.lock().unwrap(),
        (payload.len() as u64, payload.len() as u64)
    );
}

#[test]
fn a_manifest_version_higher_than_the_signed_setup_is_rejected() {
    // A validly signed older Setup labelled as a newer release (rollback / downgrade attack).
    let (key, payload, server) = (TestKey::generate(), setup_bytes(), Server::start());
    serve(
        &server,
        "1.99.0",
        &key.sign(&payload),
        Reply::Body(payload.clone()),
    );
    let error = download(&client(&server, &key, payload.len() as u64), "1.0.12").unwrap_err();
    assert!(matches!(error, SelfUpdateError::Verification(_)), "{error}");
    assert!(error.to_string().contains("1.99.0"), "{error}");
}

#[test]
fn a_signed_setup_that_is_not_newer_than_the_running_launcher_is_rejected() {
    let (key, payload, server) = (TestKey::generate(), setup_bytes(), Server::start());
    let package = selfupdate::running_version().short();
    serve(
        &server,
        &package,
        &key.sign(&payload),
        Reply::Body(payload.clone()),
    );
    let client = client(&server, &key, payload.len() as u64);
    let release = client.check(Version([1, 0, 12, 0])).unwrap().unwrap();
    // The launcher meanwhile runs the very version (or a newer one) that Setup carries.
    let error = client
        .download(&release, selfupdate::running_version(), &|_, _| {}, || {})
        .unwrap_err();
    assert!(matches!(error, SelfUpdateError::Verification(_)), "{error}");
    // And an equal or older manifest is not even offered.
    assert!(
        client
            .check(selfupdate::running_version())
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_bad_signature_is_rejected() {
    let (key, payload) = (TestKey::generate(), setup_bytes());
    let package = selfupdate::running_version().short();
    let limit = payload.len() as u64;
    let other = TestKey::generate();
    let mut tampered = payload.clone();
    tampered[1000] ^= 0xff;
    for (signature, served) in [
        (key.sign(&payload), tampered),          // right key, tampered bytes
        (other.sign(&payload), payload.clone()), // signed by a key the client does not trust
        ("AAAA".to_owned(), payload.clone()),    // not a signature
    ] {
        let server = Server::start();
        serve(&server, &package, &signature, Reply::Body(served));
        let error = download(&client(&server, &key, limit), "1.0.12").unwrap_err();
        assert!(matches!(error, SelfUpdateError::Verification(_)), "{error}");
    }
}

#[test]
fn an_oversized_content_length_is_rejected_before_reading() {
    let (key, server) = (TestKey::generate(), Server::start());
    let package = selfupdate::running_version().short();
    serve(
        &server,
        &package,
        &key.sign(b"x"),
        Reply::AnnounceOnly(10_000_000_000),
    );
    let error = download(
        &client(&server, &key, selfupdate::MAX_SETUP_BYTES),
        "1.0.12",
    )
    .unwrap_err();
    assert!(matches!(error, SelfUpdateError::Download(_)), "{error}");
    assert!(error.to_string().contains("announces more than"), "{error}");
}

#[test]
fn a_stream_exceeding_the_cap_is_aborted() {
    let (key, server) = (TestKey::generate(), Server::start());
    let package = selfupdate::running_version().short();
    // No Content-Length: only the streaming check can stop it.
    serve(&server, &package, &key.sign(b"x"), Reply::Stream(50_000));
    let error = download(&client(&server, &key, 10_000), "1.0.12").unwrap_err();
    assert!(matches!(error, SelfUpdateError::Download(_)), "{error}");
    assert!(error.to_string().contains("exceeds"), "{error}");
}

#[test]
fn an_oversized_manifest_is_rejected() {
    let (key, server) = (TestKey::generate(), Server::start());
    server.route(
        "/launcher/installer-release.json",
        Reply::Stream(selfupdate::MAX_MANIFEST_BYTES as usize + 1),
    );
    let error = client(&server, &key, 1000)
        .check(version("1.0.12"))
        .unwrap_err();
    assert!(error.to_string().contains("exceeds"), "{error}");
    server.route(
        "/launcher/installer-release.json",
        Reply::AnnounceOnly(selfupdate::MAX_MANIFEST_BYTES + 1),
    );
    let error = client(&server, &key, 1000)
        .check(version("1.0.12"))
        .unwrap_err();
    assert!(error.to_string().contains("announces more than"), "{error}");
}

#[test]
fn redirects_are_refused_for_the_manifest_and_for_setup() {
    let (key, payload, server) = (TestKey::generate(), setup_bytes(), Server::start());
    let package = selfupdate::running_version().short();
    // Manifest redirect.
    server.route(
        "/launcher/installer-release.json",
        Reply::Redirect(server.url("/elsewhere.json")),
    );
    server.route("/elsewhere.json", Reply::Body(Vec::new()));
    let error = client(&server, &key, 1000)
        .check(version("1.0.12"))
        .unwrap_err();
    assert!(error.to_string().contains("302"), "{error}");
    // Setup redirect.
    serve(
        &server,
        &package,
        &key.sign(&payload),
        Reply::Redirect(server.url("/other.exe")),
    );
    server.route("/other.exe", Reply::Body(payload.clone()));
    let error = download(&client(&server, &key, payload.len() as u64), "1.0.12").unwrap_err();
    assert!(matches!(error, SelfUpdateError::Download(_)), "{error}");
    assert!(error.to_string().contains("302"), "{error}");
}

#[test]
fn a_setup_url_on_another_origin_is_refused() {
    let (key, server) = (TestKey::generate(), Server::start());
    server.route(
        "/launcher/installer-release.json",
        Reply::Body(
            manifest("1.99.0", "http://127.0.0.2:9/Setup.exe", &key.sign(b"x")).into_bytes(),
        ),
    );
    let error = client(&server, &key, 1000)
        .check(version("1.0.12"))
        .unwrap_err();
    assert!(error.to_string().contains("origin"), "{error}");
}

#[test]
fn http_errors_and_garbage_manifests_fail_the_check() {
    let (key, server) = (TestKey::generate(), Server::start());
    assert!(
        client(&server, &key, 1000)
            .check(version("1.0.12"))
            .is_err(),
        "404"
    );
    server.route(
        "/launcher/installer-release.json",
        Reply::Body(b"not json".to_vec()),
    );
    assert!(
        client(&server, &key, 1000)
            .check(version("1.0.12"))
            .is_err()
    );
}
