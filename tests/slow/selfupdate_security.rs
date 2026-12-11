//! The self-update's trust rules are tested against a local scripted HTTP server: signature, size
//! caps, redirects, the manifest format and the binding of the offered version to the signed exe.
//!
//! The built `genonline_launcher.exe` is the payload, so `selfupdate::exe_version` runs on real
//! bytes. Signatures come from a throwaway key pair generated per test, formatted like the output
//! of `cargo packager signer`. Nothing is started and no real folder is touched.

use base64::Engine;
use genonline_launcher::{
    game::paths::AppPaths,
    launcher::uninstall::EntryStore,
    updater::selfupdate::{self, SelfUpdateClient, SelfUpdateConfig, SelfUpdateError, Version},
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
        let pair = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519)
            .unwrap();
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

/// The built launcher, the payload of every release here.
fn setup_bytes() -> Vec<u8> {
    std::fs::read(env!("CARGO_BIN_EXE_genonline_launcher"))
        .expect("the built genonline_launcher.exe")
}

fn manifest_with(offered: &str, setup_url: &str, signature: &str, format: &str) -> String {
    serde_json::json!({
        "version": offered,
        "notes": "test",
        "pub_date": "2026-11-14T12:00:00Z",
        // The 32-bit launcher reads windows-i686 only.
        "platforms": {
            "windows-i686": { "url": setup_url, "signature": signature, "format": format }
        }
    })
    .to_string()
}

fn manifest(offered: &str, setup_url: &str, signature: &str) -> String {
    manifest_with(offered, setup_url, signature, "exe")
}

fn client(server: &Server, key: &TestKey, max_setup_bytes: u64) -> SelfUpdateClient {
    SelfUpdateClient::new(SelfUpdateConfig {
        enabled: true,
        source: Url::parse(&server.url("/launcher/installer-release.json")).unwrap(),
        platform: "windows-i686",
        public_key: key.public.clone(),
        allow_http: true,
        max_exe_bytes: max_setup_bytes,
    })
}

const SETUP_PATH: &str = "/launcher/GenOnlineLauncher-test.exe";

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
fn the_built_launcher_carries_the_package_version() {
    assert_eq!(
        selfupdate::exe_version(&setup_bytes()).unwrap(),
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
        (key.sign(&payload), tampered), // Signed with the right key, but the bytes are tampered.
        (other.sign(&payload), payload.clone()), // Signed by a key the client does not trust.
        ("AAAA".to_owned(), payload.clone()), // Not a signature at all.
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
    let error = download(&client(&server, &key, selfupdate::MAX_EXE_BYTES), "1.0.12").unwrap_err();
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
    server.route(
        "/launcher/installer-release.json",
        Reply::Redirect(server.url("/elsewhere.json")),
    );
    server.route("/elsewhere.json", Reply::Body(Vec::new()));
    let error = client(&server, &key, 1000)
        .check(version("1.0.12"))
        .unwrap_err();
    assert!(error.to_string().contains("302"), "{error}");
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

#[test]
fn only_a_signed_exe_release_is_accepted() {
    // Any format but exe fails the check, which the home treats like an unreachable release service.
    let (key, server) = (TestKey::generate(), Server::start());
    for format in ["nsis", "msi", ""] {
        server.route(
            "/launcher/installer-release.json",
            Reply::Body(
                manifest_with("1.99.0", &server.url(SETUP_PATH), &key.sign(b"x"), format)
                    .into_bytes(),
            ),
        );
        let error = client(&server, &key, 1000)
            .check(version("1.0.12"))
            .unwrap_err();
        assert!(matches!(error, SelfUpdateError::Check(_)), "{error}");
        assert!(error.to_string().contains("format"), "{error}");
    }
    // No entry for this platform.
    server.route(
        "/launcher/installer-release.json",
        Reply::Body(
            serde_json::json!({
                "version": "1.99.0",
                "platforms": { "windows-x86_64": {
                    "url": server.url(SETUP_PATH), "signature": "x", "format": "exe"
                } }
            })
            .to_string()
            .into_bytes(),
        ),
    );
    let error = client(&server, &key, 1000)
        .check(version("1.0.12"))
        .unwrap_err();
    assert!(error.to_string().contains("windows-i686"), "{error}");
    // Pre-release versions are never offered.
    server.route(
        "/launcher/installer-release.json",
        Reply::Body(manifest("1.99.0-beta.1", &server.url(SETUP_PATH), "x").into_bytes()),
    );
    assert!(
        client(&server, &key, 1000)
            .check(version("1.0.12"))
            .is_err()
    );
}

/// The replacing copy, with nothing waited for or started and no registry entry.
struct NoSystem;

impl selfupdate::ReplaceSystem for NoSystem {
    fn wait_for_exit(&self, _pid: u32, _timeout: std::time::Duration) -> std::io::Result<()> {
        Ok(())
    }
    fn start_launcher(
        &self,
        _exe: &std::path::Path,
        _args: &[std::ffi::OsString],
        _working_dir: &std::path::Path,
    ) -> std::io::Result<()> {
        Ok(())
    }
    fn entry(&self, _paths: &AppPaths) -> Option<Box<dyn EntryStore>> {
        None
    }
}

#[test]
fn a_staged_copy_never_replaces_the_very_same_launcher() {
    // A staged copy started by hand (or left over) must not reinstall the launcher it already is:
    // the built launcher stands in for an installed one of exactly the running version and bytes.
    // A newer installed launcher is refused too (`refuses` in src/updater/selfupdate.rs).
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(dir.path());
    std::fs::create_dir_all(paths.local_root()).unwrap();
    let installed = setup_bytes();
    std::fs::write(paths.installed_exe(), &installed).unwrap();
    let staged = selfupdate::stage(&paths, selfupdate::running_version(), &installed).unwrap();
    let args = selfupdate::ReplaceArgs {
        parent_pid: 1,
        data_dir: Some(dir.path().to_path_buf()),
    };
    assert_eq!(selfupdate::replace(&args, &paths, &staged, &NoSystem), 1);
    assert_eq!(std::fs::read(paths.installed_exe()).unwrap(), installed);
    let result = selfupdate::take_last_result(&paths).unwrap();
    assert!(!result.ok);
    assert!(result.message.unwrap().contains("already version"));
}

#[test]
fn a_staged_copy_replaces_another_build_of_its_own_version() {
    // A rebuilt copy of the running version, which the player chose to install at start-up,
    // replaces the installed launcher.
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(dir.path());
    std::fs::create_dir_all(paths.local_root()).unwrap();
    let installed = setup_bytes();
    std::fs::write(paths.installed_exe(), &installed).unwrap();
    let mut rebuilt = installed.clone();
    rebuilt.extend_from_slice(b"another build");
    let staged = selfupdate::stage(&paths, selfupdate::running_version(), &rebuilt).unwrap();
    let args = selfupdate::ReplaceArgs {
        parent_pid: 1,
        data_dir: Some(dir.path().to_path_buf()),
    };
    assert_eq!(selfupdate::replace(&args, &paths, &staged, &NoSystem), 0);
    assert_eq!(std::fs::read(paths.installed_exe()).unwrap(), rebuilt);
}
