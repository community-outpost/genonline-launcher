use super::*;
use crate::testutil::{Reply, Server};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
};

/// The request for the Test pointer of this system's Zero Hour client, with `suffix` after its key.
fn pointer_request(suffix: &str) -> String {
    let key = pointer_key(profile::Active::CLIENT_FEED, Game::ZeroHour, Channel::Test).unwrap();
    format!("GET /{key}{suffix}")
}

fn loopback_bucket(bases: &[String]) -> HttpBucket {
    // Keep the production client and timeout. Only the test origins use plain HTTP.
    let mut bucket = HttpBucket::new(&["https://127.0.0.1/".into()]).unwrap();
    bucket.bases = bases.iter().map(|base| Url::parse(base).unwrap()).collect();
    bucket
}

fn latest_on_loopback(bases: &[String], keys: &ContentKeys) -> Result<Latest, DeliveryError> {
    latest(&loopback_bucket(bases), keys, Game::ZeroHour, Channel::Test)
}

fn signed_pointer(sequence: u64) -> (ContentKeys, Vec<u8>, Vec<u8>) {
    let pair =
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    let public =
        base64::engine::general_purpose::STANDARD.encode(pair.pk.to_box().unwrap().to_string());
    let keys = ContentKeys::parse(&[public]).unwrap();
    let bytes = serde_json::to_vec(&serde_json::json!({
        "format": FORMAT,
        "release": format!("r{sequence}"),
        "manifest_sha256": "a".repeat(64),
        "sequence": sequence,
    }))
    .unwrap();
    let signature = minisign::sign(
        Some(&pair.pk),
        &pair.sk,
        io::Cursor::new(&bytes),
        Some("test"),
        None,
    )
    .unwrap()
    .to_string()
    .into_bytes();
    (keys, bytes, signature)
}

fn serve_pointer(server: &Server, bytes: Vec<u8>, signature: Vec<u8>) {
    server.route(&pointer_request(""), Reply::ok(bytes));
    server.route(&pointer_request(".minisig"), Reply::ok(signature));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_incomplete_primary_pair_falls_back_to_a_verified_mirror_pair() {
    let primary = Server::start().await;
    let mirror = Server::start().await;
    let (keys, bytes, signature) = signed_pointer(12);
    let (_, newer, _) = signed_pointer(13);
    primary.route(&pointer_request(""), Reply::ok(newer));
    serve_pointer(&mirror, bytes, signature);
    let bases = [primary.url("/"), mirror.url("/")];

    let found = tokio::task::spawn_blocking(move || latest_on_loopback(&bases, &keys))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(found.sequence, 12);
    assert_eq!(
        primary.requests(),
        [pointer_request(""), pointer_request(".minisig")]
    );
    assert_eq!(mirror.requests(), primary.requests());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_pointer_body_times_out_while_the_primary_is_still_connected() {
    let primary = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mirror = Server::start().await;
    let (keys, bytes, signature) = signed_pointer(12);
    serve_pointer(&mirror, bytes, signature);
    let bases = [
        format!("http://{}/", primary.local_addr().unwrap()),
        mirror.url("/"),
    ];
    let (close, held_open) = oneshot::channel();
    let stall = tokio::spawn(async move {
        let (mut socket, _) = primary.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(socket.read_u8().await.unwrap());
        }
        assert!(request.starts_with(pointer_request(" ").as_bytes()));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let _ = held_open.await;
    });
    let mut fetch = tokio::task::spawn_blocking(move || latest_on_loopback(&bases, &keys));

    let result = tokio::time::timeout(Duration::from_secs(9), &mut fetch).await;
    let _ = close.send(());
    stall.await.unwrap();
    let found = match result {
        Ok(result) => result.unwrap().unwrap(),
        Err(_) => {
            let _ = fetch.await;
            panic!("healthy mirror was not tried before the stalled primary was disconnected");
        }
    };
    assert_eq!(found.sequence, 12);
    assert_eq!(
        mirror.requests(),
        [pointer_request(""), pointer_request(".minisig")]
    );
}

async fn terminal_failure(
    bases: [String; 2],
    keys: ContentKeys,
    remains_published: bool,
) -> DeliveryError {
    tokio::task::spawn_blocking(move || {
        let bucket = loopback_bucket(&bases);
        let error = latest(&bucket, &keys, Game::ZeroHour, Channel::Test).unwrap_err();
        assert_eq!(
            resolve_pointer(&bucket, &keys, Game::ZeroHour, Channel::Test, true),
            remains_published
        );
        error
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn all_document_404s_mark_a_previously_known_channel_unpublished() {
    let primary = Server::start().await;
    let mirror = Server::start().await;
    let (keys, _, _) = signed_pointer(12);

    let error = terminal_failure([primary.url("/"), mirror.url("/")], keys, false).await;

    assert!(matches!(error, DeliveryError::NotFound), "{error:?}");
    assert_eq!(primary.requests(), vec![pointer_request(""); 2]);
    assert_eq!(mirror.requests(), primary.requests());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_404_does_not_hide_an_earlier_fetch_failure() {
    let primary = Server::start().await;
    let mirror = Server::start().await;
    let (keys, pointer, _) = signed_pointer(12);
    let bases = [primary.url("/"), mirror.url("/")];

    primary.route(&pointer_request(""), Reply::status(503));
    let error = terminal_failure(bases.clone(), keys, true).await;
    assert!(
        matches!(error, DeliveryError::Fetch(ref detail) if detail.contains("HTTP 503")),
        "{error:?}"
    );

    let (keys, _, _) = signed_pointer(12);
    primary.route(&pointer_request(""), Reply::ok(pointer));
    let error = terminal_failure(bases, keys, true).await;
    assert!(
        matches!(error, DeliveryError::Fetch(ref detail) if detail.contains(".minisig: HTTP 404")),
        "{error:?}"
    );
    assert_eq!(mirror.requests(), vec![pointer_request(""); 4]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_503_does_not_hide_a_signature_failure() {
    let primary = Server::start().await;
    let mirror = Server::start().await;
    let (keys, pointer, _) = signed_pointer(12);
    serve_pointer(&primary, pointer, b"not a signature".to_vec());
    mirror.route(&pointer_request(""), Reply::status(503));

    let error = terminal_failure([primary.url("/"), mirror.url("/")], keys, true).await;

    assert!(matches!(error, DeliveryError::Signature(_)), "{error:?}");
    assert_eq!(mirror.requests(), vec![pointer_request(""); 2]);
}
