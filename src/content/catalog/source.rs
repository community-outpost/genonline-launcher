//! Where an item downloads from: its S3 bucket folder, listed anonymously, or its direct link after
//! the share-link rewriting. Every download is HTTPS, redirects included; only the bucket listing,
//! which carries no file content, is plain HTTP.

use super::{CatalogError, Item, S3Location};
use crate::{platform::fsutil, updater::Cancel};
use reqwest::{Url, blocking::Client};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The blocking client applies it to the headers and to each body read, so it is an idle limit.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// A listing page is at most 1000 keys.
const LISTING_LIMIT: u64 = 8 * 1024 * 1024;
const MAX_KEYS: usize = 100_000;

/// The HTTPS client of the catalog: no redirect to anything but HTTPS, at most ten.
pub(crate) fn client() -> Result<Client, CatalogError> {
    crate::platform::tls::ensure_provider();
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if attempt.url().scheme() != "https" {
                attempt.error("a redirect away from https")
            } else {
                attempt.follow()
            }
        }))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(IDLE_TIMEOUT)
        .user_agent(concat!("genonline-launcher/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| CatalogError::Fetch(error.to_string()))
}

/// A direct link after rewriting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// The launcher downloads it.
    Direct(Url),
    /// A web page (ModDB), for the browser.
    Browser(Url),
}

/// The item's direct link, rewritten so it downloads: `http` becomes `https`, a Dropbox share
/// gets `dl=1` and a OneDrive embed becomes a download. ModDB pages are for the browser. No link,
/// or one that is not a web address, gives `None`.
pub fn simple_link(item: &Item) -> Option<Link> {
    rewrite_link(item.download_link.as_deref()?)
}

pub fn rewrite_link(raw: &str) -> Option<Link> {
    let mut url = Url::parse(raw.trim()).ok()?;
    match url.scheme() {
        "https" => {}
        "http" => url.set_scheme("https").ok()?,
        _ => return None,
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    if host == "moddb.com" || host.ends_with(".moddb.com") {
        return Some(Link::Browser(url));
    }
    if host == "dropbox.com" {
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(name, _)| name != "dl")
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        url.query_pairs_mut()
            .clear()
            .extend_pairs(pairs)
            .append_pair("dl", "1");
    }
    if host == "onedrive.live.com" && url.path() == "/embed" {
        url.set_path("/download");
    }
    Some(Link::Direct(url))
}

/// Whether the launcher can download the item itself: it has a bucket or a direct link.
pub fn installable(item: &Item) -> bool {
    item.s3.is_some() || matches!(simple_link(item), Some(Link::Direct(_)))
}

/// `<scheme>://<host[:port]>/` of a bucket host, refusing anything but a plain `host[:port]`.
fn bucket_base(location: &S3Location, scheme: &str) -> Result<Url, CatalogError> {
    let bad = || CatalogError::Parse(format!("bad S3 host {:?}", location.host));
    if location.host.contains(['/', '\\', '@', '?', '#']) {
        return Err(bad());
    }
    let base = Url::parse(&format!("{scheme}://{}/", location.host)).map_err(|_| bad())?;
    if base.host_str().is_none() || location.bucket.contains(['/', '\\']) {
        return Err(bad());
    }
    Ok(base)
}

/// The ListObjectsV2 request of a bucket folder, from `token` on.
pub fn listing_url(location: &S3Location, token: Option<&str>) -> Result<Url, CatalogError> {
    // The MinIO port serves only plain HTTP and the HTTPS proxy refuses listings; every object is
    // still fetched over HTTPS and checked against the listed size and MD5.
    let mut url = bucket_base(location, "http")?;
    url.path_segments_mut()
        .map_err(|_| CatalogError::Parse("bad S3 host".into()))?
        .pop_if_empty()
        .push(&location.bucket);
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("list-type", "2")
            .append_pair("prefix", &format!("{}/", location.folder));
        if let Some(token) = token {
            query.append_pair("continuation-token", token);
        }
    }
    Ok(url)
}

/// The anonymous GET of one object, over HTTPS on the default port of the bucket's host.
pub fn object_url(location: &S3Location, key: &str) -> Result<Url, CatalogError> {
    let mut url = bucket_base(location, "https")?;
    url.set_port(None)
        .map_err(|_| CatalogError::Parse("bad S3 host".into()))?;
    url.path_segments_mut()
        .map_err(|_| CatalogError::Parse("bad S3 host".into()))?
        .pop_if_empty()
        .push(&location.bucket)
        .extend(key.split('/'));
    Ok(url)
}

/// One file of a bucket folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct S3Object {
    pub key: String,
    pub size: u64,
    /// The ETag when it is the MD5 of the file (32 hex digits, not a multipart ETag).
    pub md5: Option<[u8; 16]>,
}

/// The objects of one ListObjectsV2 page and the token of the next page.
pub fn parse_listing(xml: &str) -> Result<(Vec<S3Object>, Option<String>), CatalogError> {
    let document =
        roxmltree::Document::parse(xml).map_err(|error| CatalogError::Parse(error.to_string()))?;
    let root = document.root_element();
    if root.tag_name().name() != "ListBucketResult" {
        return Err(CatalogError::Parse(format!(
            "S3 answered {}",
            root.tag_name().name()
        )));
    }
    let child_text = |node: roxmltree::Node, name: &str| {
        node.children()
            .find(|child| child.tag_name().name() == name)
            .and_then(|child| child.text())
            .map(str::to_owned)
    };
    let mut objects = Vec::new();
    for contents in root
        .children()
        .filter(|node| node.tag_name().name() == "Contents")
    {
        let key = child_text(contents, "Key")
            .ok_or_else(|| CatalogError::Parse("an object without a key".into()))?;
        let size = child_text(contents, "Size")
            .and_then(|size| size.trim().parse().ok())
            .ok_or_else(|| CatalogError::Parse(format!("{key:?}: no size")))?;
        let etag = child_text(contents, "ETag").unwrap_or_default();
        let md5 = md5_from_hex(etag.trim().trim_matches('"'));
        objects.push(S3Object { key, size, md5 });
    }
    let truncated = child_text(root, "IsTruncated").is_some_and(|value| value.trim() == "true");
    let next = child_text(root, "NextContinuationToken").filter(|_| truncated);
    if truncated && next.is_none() {
        return Err(CatalogError::Parse(
            "a truncated listing without a token".into(),
        ));
    }
    Ok((objects, next))
}

/// Every object of the bucket folder, as paths relative to the folder. Folder markers are left out.
pub fn list_bucket(
    client: &Client,
    location: &S3Location,
    cancel: &Cancel,
) -> Result<Vec<S3Object>, CatalogError> {
    let prefix = format!("{}/", location.folder);
    let mut objects = Vec::new();
    let mut token: Option<String> = None;
    let mut seen = std::collections::HashSet::new();
    loop {
        cancel.check()?;
        let body = listing_page(client, location, token.as_deref())?;
        let (page, next) = parse_listing(&String::from_utf8_lossy(&body))?;
        for mut object in page {
            // The server is asked for this prefix; anything else is not this item's.
            let Some(relative) = object.key.strip_prefix(&prefix) else {
                continue;
            };
            if relative.is_empty() || relative.ends_with('/') {
                continue;
            }
            object.key = relative.to_owned();
            objects.push(object);
        }
        if objects.len() > MAX_KEYS {
            return Err(CatalogError::TooLarge);
        }
        match next {
            Some(next) if seen.insert(next.clone()) => token = Some(next),
            Some(_) => return Err(CatalogError::Parse("the listing repeats a token".into())),
            None => return Ok(objects),
        }
    }
}

/// One listing page: anonymous, and signed with the manifest's keys only when the bucket answers
/// AccessDenied and the manifest has keys. Errors never carry the keys or the signature.
fn listing_page(
    client: &Client,
    location: &S3Location,
    token: Option<&str>,
) -> Result<Vec<u8>, CatalogError> {
    let url = listing_url(location, token)?;
    let (status, body) = read_page(client.get(url.clone()))?;
    if status.is_success() {
        return Ok(body);
    }
    let denied = status == reqwest::StatusCode::FORBIDDEN
        && String::from_utf8_lossy(&body).contains("<Code>AccessDenied</Code>");
    let Some(credentials) = location.credentials.as_ref().filter(|_| denied) else {
        return Err(CatalogError::Http(status.as_u16()));
    };
    let amz_date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let (url, authorization) = sign_get(&url, credentials, &amz_date)?;
    let (status, body) = read_page(
        client
            .get(url)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", EMPTY_SHA256)
            .header(reqwest::header::AUTHORIZATION, authorization),
    )?;
    if status.is_success() {
        Ok(body)
    } else {
        Err(CatalogError::Http(status.as_u16()))
    }
}

fn read_page(
    request: reqwest::blocking::RequestBuilder,
) -> Result<(reqwest::StatusCode, Vec<u8>), CatalogError> {
    let response = request
        .send()
        .map_err(|error| CatalogError::Fetch(error.to_string()))?;
    let status = response.status();
    let mut body = Vec::new();
    response
        .take(LISTING_LIMIT + 1)
        .read_to_end(&mut body)
        .map_err(|error| CatalogError::Fetch(error.to_string()))?;
    if body.len() as u64 > LISTING_LIMIT {
        return Err(CatalogError::TooLarge);
    }
    Ok((status, body))
}

/// SHA-256 of an empty body: a listing is a GET.
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

pub(super) fn lower_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// An MD5 written as 32 hex digits. `None` for anything else, such as a multipart ETag.
pub(super) fn md5_from_hex(text: &str) -> Option<[u8; 16]> {
    fsutil::is_hex(text, 32).then(|| {
        let mut md5 = [0u8; 16];
        for (at, byte) in md5.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).unwrap_or(0);
        }
        md5
    })
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::{KeyInit, Mac};
    let mut mac =
        hmac::Hmac::<sha2::Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// AWS percent-encoding: everything but `A-Z a-z 0-9 - _ . ~`.
fn aws_encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// AWS Signature Version 4 (region `us-east-1`, service `s3`) of a GET without a body: the URL
/// with its canonical query and the `Authorization` value. It signs `host`, `x-amz-content-sha256`
/// and `x-amz-date`, which the request must send as given.
fn sign_get(
    url: &Url,
    credentials: &super::S3Credentials,
    amz_date: &str,
) -> Result<(Url, String), CatalogError> {
    use sha2::Digest;
    let host = url
        .host_str()
        .ok_or_else(|| CatalogError::Parse("no host".into()))?;
    let host = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(name, value)| (aws_encode(&name), aws_encode(&value)))
        .collect();
    pairs.sort();
    let query = pairs
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    let mut signed = url.clone();
    signed.set_query((!query.is_empty()).then_some(query.as_str()));
    let headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical = format!(
        "GET\n{}\n{query}\nhost:{host}\nx-amz-content-sha256:{EMPTY_SHA256}\nx-amz-date:{amz_date}\n\n{headers}\n{EMPTY_SHA256}",
        url.path()
    );
    let day = amz_date.get(..8).unwrap_or_default();
    let scope = format!("{day}/us-east-1/s3/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        lower_hex(&sha2::Sha256::digest(canonical.as_bytes()))
    );
    let key = ["us-east-1", "s3", "aws4_request"].iter().fold(
        hmac_sha256(
            format!("AWS4{}", credentials.secret_key).as_bytes(),
            day.as_bytes(),
        ),
        |key, part| hmac_sha256(&key, part.as_bytes()),
    );
    let signature = lower_hex(&hmac_sha256(&key, to_sign.as_bytes()));
    Ok((
        signed,
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={headers}, Signature={signature}",
            credentials.access_key
        ),
    ))
}

/// `<file>.part`, where a download grows until it is complete.
pub fn part_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

fn status_error(url: &Url, status: reqwest::StatusCode) -> CatalogError {
    match status.as_u16() {
        401 | 403 => CatalogError::HostRefused(url.to_string()),
        code => CatalogError::Http(code),
    }
}

/// Downloads `url` to `target` through `<target>.part`, resuming a part left by an earlier attempt
/// when the host serves ranges. `progress` gets the bytes received so far and the total when the
/// host tells it. At most `limit` bytes are accepted.
pub fn download(
    client: &Client,
    url: &Url,
    target: &Path,
    limit: u64,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<u64, CatalogError> {
    let part = part_path(target);
    let offset = fs::metadata(&part).map_or(0, |meta| meta.len());
    let resumed = (offset > 0)
        .then(|| ranged_get(client, url, offset))
        .flatten();
    let (mut response, start) = match resumed {
        Some(response) => (response, offset),
        None => {
            let response = client
                .get(url.clone())
                .send()
                .map_err(|error| CatalogError::Fetch(error.to_string()))?;
            if !response.status().is_success() {
                return Err(status_error(url, response.status()));
            }
            (response, 0)
        }
    };
    let total = response.content_length().map(|length| length + start);
    if total.is_some_and(|total| total > limit) {
        return Err(CatalogError::TooLarge);
    }
    let mut file = if start == 0 {
        fs::File::create(&part)?
    } else {
        fs::OpenOptions::new().append(true).open(&part)?
    };
    let mut received = start;
    let mut buffer = vec![0u8; 256 * 1024];
    progress(received, total);
    loop {
        cancel.check()?;
        let read = response
            .read(&mut buffer)
            .map_err(|error| CatalogError::Fetch(error.to_string()))?;
        if read == 0 {
            break;
        }
        received += read as u64;
        if received > limit {
            return Err(CatalogError::TooLarge);
        }
        file.write_all(&buffer[..read])?;
        progress(received, total);
    }
    file.sync_all()?;
    drop(file);
    if total.is_some_and(|total| total != received) {
        return Err(CatalogError::Fetch(format!(
            "{received} of {} bytes",
            total.unwrap_or(0)
        )));
    }
    if target.exists() {
        fs::remove_file(target)?;
    }
    fs::rename(&part, target)?;
    Ok(received)
}

/// The object from byte `offset` on, only when the host answers 206 from that byte.
fn ranged_get(client: &Client, url: &Url, offset: u64) -> Option<reqwest::blocking::Response> {
    use reqwest::header::{CONTENT_RANGE, RANGE};
    let response = client
        .get(url.clone())
        .header(RANGE, format!("bytes={offset}-"))
        .send()
        .ok()?;
    let start = response
        .headers()
        .get(CONTENT_RANGE)?
        .to_str()
        .ok()
        .and_then(crate::updater::client::parse_content_range)?
        .0;
    (response.status() == reqwest::StatusCode::PARTIAL_CONTENT && start == offset)
        .then_some(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(raw: &str) -> String {
        match rewrite_link(raw) {
            Some(Link::Direct(url)) => url.to_string(),
            other => panic!("{raw}: {other:?}"),
        }
    }

    #[test]
    fn share_links_are_rewritten_to_downloads() {
        assert_eq!(
            direct("https://www.dropbox.com/scl/fo/t6l/APX?rlkey=o59&st=mja&dl=0"),
            "https://www.dropbox.com/scl/fo/t6l/APX?rlkey=o59&st=mja&dl=1"
        );
        assert_eq!(
            direct("https://www.dropbox.com/scl/fi/x/a.zip?rlkey=n&dl=1"),
            "https://www.dropbox.com/scl/fi/x/a.zip?rlkey=n&dl=1"
        );
        assert_eq!(
            direct("https://www.dropbox.com/s/x/a.big"),
            "https://www.dropbox.com/s/x/a.big?dl=1"
        );
        assert_eq!(
            direct("https://onedrive.live.com/embed?resid=8A94%21111&authkey=!AOB9"),
            "https://onedrive.live.com/download?resid=8A94%21111&authkey=!AOB9"
        );
        let drive = "https://drive.usercontent.google.com/u/0/uc?id=1--awud&export=download";
        assert_eq!(direct(drive), drive);
        assert_eq!(
            direct(" http://gen.insave.ovh/coldwarcrisis/469_CWC_genlauncher.zip "),
            "https://gen.insave.ovh/coldwarcrisis/469_CWC_genlauncher.zip"
        );
        assert!(matches!(
            rewrite_link("https://www.moddb.com/mods/forgenerals/downloads/forgenerals-v101804"),
            Some(Link::Browser(_))
        ));
        for none in [
            "",
            "''",
            "ftp://example.test/a.zip",
            "file:///C:/a.zip",
            "not a link",
        ] {
            assert_eq!(rewrite_link(none), None, "{none}");
        }
    }

    #[test]
    fn s3_lists_over_http_and_downloads_over_https() {
        let location = S3Location {
            host: "gen.insave.ovh:9000".into(),
            bucket: "improved-ai".into(),
            folder: "Improved AI 1.2".into(),
            credentials: None,
        };
        assert_eq!(
            listing_url(&location, None).unwrap().as_str(),
            "http://gen.insave.ovh:9000/improved-ai?list-type=2&prefix=Improved+AI+1.2%2F"
        );
        assert!(
            listing_url(&location, Some("a+b="))
                .unwrap()
                .as_str()
                .ends_with("&continuation-token=a%2Bb%3D")
        );
        assert_eq!(
            object_url(&location, "Improved AI 1.2/!Data #1.big")
                .unwrap()
                .as_str(),
            "https://gen.insave.ovh/improved-ai/Improved%20AI%201.2/!Data%20%231.big"
        );
        for host in ["evil.test/x", "user@evil.test", "evil.test?a", ""] {
            let location = S3Location {
                host: host.into(),
                ..location.clone()
            };
            assert!(listing_url(&location, None).is_err(), "{host}");
            assert!(object_url(&location, "a.big").is_err(), "{host}");
        }
    }

    /// The "GET Bucket (List Objects)" example of the AWS Signature Version 4 documentation.
    #[test]
    fn listings_are_signed_as_aws_documents() {
        let credentials = crate::content::catalog::S3Credentials {
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
        };
        let url =
            Url::parse("https://examplebucket.s3.amazonaws.com/?prefix=J&max-keys=2").unwrap();
        let (signed, authorization) = sign_get(&url, &credentials, "20130524T000000Z").unwrap();
        assert_eq!(
            authorization,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;x-amz-content-sha256;x-amz-date, \
             Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
        );
        assert_eq!(signed.query(), Some("max-keys=2&prefix=J"));
        // A real listing query keeps its encoding when it is sent.
        let location = S3Location {
            host: "gen.insave.ovh:9000".into(),
            bucket: "improved-ai".into(),
            folder: "Improved AI 1.2".into(),
            credentials: None,
        };
        let (signed, _) = sign_get(
            &listing_url(&location, None).unwrap(),
            &credentials,
            "20130524T000000Z",
        )
        .unwrap();
        assert_eq!(
            signed.as_str(),
            "http://gen.insave.ovh:9000/improved-ai?list-type=2&prefix=Improved%20AI%201.2%2F"
        );
    }

    #[test]
    fn listings_give_keys_sizes_and_md5() {
        let (objects, next) = parse_listing(include_str!("testdata/listing.xml")).unwrap();
        assert_eq!(next.as_deref(), Some("bW9kL09GU19BbHBoYV8wXzNfMTdiLjd6"));
        assert_eq!(objects.len(), 3);
        assert_eq!(
            objects[0].key,
            "ofs-individual-files/!!OFS_ALPHA_Window_16_9.big"
        );
        assert_eq!(objects[0].size, 8_514_626);
        assert_eq!(
            objects[0].md5.unwrap()[..4],
            [0x9f, 0x26, 0x28, 0x7f],
            "the quotes of the ETag are dropped"
        );
        assert_eq!(objects[1].md5, None, "a multipart ETag is no MD5");
        let (last, next) =
            parse_listing("<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>")
                .unwrap();
        assert!(last.is_empty() && next.is_none());
        for bad in [
            "<Error><Code>AccessDenied</Code></Error>",
            "<ListBucketResult><Contents><Key>a</Key></Contents></ListBucketResult>",
            "<ListBucketResult><IsTruncated>true</IsTruncated></ListBucketResult>",
            "not xml",
        ] {
            assert!(parse_listing(bad).is_err(), "{bad}");
        }
    }

    /// Keys and hosts from a listing or manifest reach errors escaped.
    #[test]
    fn listing_and_host_errors_are_escaped() {
        let error = parse_listing(
            "<ListBucketResult><Contents><Key>a&#13;&#10;b&#27;[31m</Key></Contents></ListBucketResult>",
        )
        .unwrap_err()
        .to_string();
        assert!(!error.contains(['\r', '\n', '\u{1b}']), "{error}");
        let location = S3Location {
            host: "a\r\nb/".into(),
            bucket: "b".into(),
            folder: "f".into(),
            credentials: None,
        };
        let error = listing_url(&location, None).unwrap_err().to_string();
        assert!(!error.contains(['\r', '\n']), "{error}");
    }

    /// A refused anonymous listing is signed and asked again only when the manifest has keys.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_denied_listing_is_retried_signed_only_with_keys() {
        let server = crate::testutil::Server::start().await;
        let denied = crate::testutil::Reply {
            status: 403,
            headers: Vec::new(),
            body: b"<Error><Code>AccessDenied</Code></Error>".to_vec(),
        };
        server.route("GET /bucket?list-type=2&prefix=f%2F", denied);
        let host = server.addr.to_string();
        let requests = tokio::task::spawn_blocking(move || {
            let client = client().unwrap();
            let mut location = S3Location {
                host,
                bucket: "bucket".into(),
                folder: "f".into(),
                credentials: None,
            };
            let anonymous = list_bucket(&client, &location, &Cancel::new());
            assert!(
                matches!(anonymous, Err(CatalogError::Http(403))),
                "{anonymous:?}"
            );
            location.credentials = Some(crate::content::catalog::S3Credentials {
                access_key: "TESTKEY".into(),
                secret_key: "TESTSECRET".into(),
            });
            let signed = list_bucket(&client, &location, &Cancel::new());
            let shown = format!("{signed:?}");
            assert!(matches!(signed, Err(CatalogError::Http(403))), "{shown}");
            assert!(!shown.contains("TESTKEY") && !shown.contains("TESTSECRET"));
        })
        .await;
        requests.unwrap();
        assert_eq!(server.requests().len(), 3, "{:?}", server.requests());
    }

    /// Tokens that come back in a cycle (A, B, A) end the listing instead of looping forever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_listing_whose_tokens_cycle_fails() {
        let server = crate::testutil::Server::start().await;
        let page = |next: &str| {
            crate::testutil::Reply::ok(format!(
                "<ListBucketResult><IsTruncated>true</IsTruncated>\
                 <NextContinuationToken>{next}</NextContinuationToken></ListBucketResult>"
            ))
        };
        let first = "GET /bucket?list-type=2&prefix=f%2F";
        server.route(first, page("A"));
        server.route(&format!("{first}&continuation-token=A"), page("B"));
        server.route(&format!("{first}&continuation-token=B"), page("A"));
        let host = server.addr.to_string();
        tokio::task::spawn_blocking(move || {
            let location = S3Location {
                host,
                bucket: "bucket".into(),
                folder: "f".into(),
                credentials: None,
            };
            let listed = list_bucket(&client().unwrap(), &location, &Cancel::new());
            assert!(matches!(listed, Err(CatalogError::Parse(_))), "{listed:?}");
        })
        .await
        .unwrap();
        assert_eq!(server.requests().len(), 3, "{:?}", server.requests());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn downloads_report_progress_and_refusals_are_typed() {
        let server = crate::testutil::Server::start().await;
        server.route("GET /a.zip", crate::testutil::Reply::ok(vec![7u8; 1000]));
        server.route("GET /refused", crate::testutil::Reply::status(403));
        let (file_url, refused_url) = (server.url("/a.zip"), server.url("/refused"));
        tokio::task::spawn_blocking(move || {
            let client = client().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("a.zip");
            let url = Url::parse(&file_url).unwrap();
            let mut seen = Vec::new();
            let size = download(
                &client,
                &url,
                &target,
                10_000,
                &Cancel::new(),
                &mut |r, t| seen.push((r, t)),
            )
            .unwrap();
            assert_eq!(size, 1000);
            assert_eq!(fs::read(&target).unwrap(), vec![7u8; 1000]);
            assert!(!part_path(&target).exists());
            assert_eq!(seen.last(), Some(&(1000, Some(1000))));
            // A host that sends no ranges starts over instead of appending.
            fs::write(part_path(&target), b"stale").unwrap();
            download(
                &client,
                &url,
                &target,
                10_000,
                &Cancel::new(),
                &mut |_, _| {},
            )
            .unwrap();
            assert_eq!(fs::read(&target).unwrap().len(), 1000);
            assert!(matches!(
                download(&client, &url, &target, 999, &Cancel::new(), &mut |_, _| {}),
                Err(CatalogError::TooLarge)
            ));
            let refused = Url::parse(&refused_url).unwrap();
            assert!(matches!(
                download(
                    &client,
                    &refused,
                    &target,
                    10,
                    &Cancel::new(),
                    &mut |_, _| {}
                ),
                Err(CatalogError::HostRefused(_))
            ));
        })
        .await
        .unwrap();
    }
}
