//! The CDN update manifest (`Models/UpdateManifest.cs`) and the identities and links
//! derived from it.

use super::UpdateError;
use crate::{platform::fsutil, settings::config::UpdaterSettings};
use percent_encoding::percent_decode_str;
use regex::RegexBuilder;
use serde::Deserialize;
use url::Url;

/// Every field is optional so that validation, not the parser, reports a missing one.
#[derive(Deserialize)]
struct RawManifest {
    version: Option<String>,
    download_url: Option<String>,
    size: Option<i64>,
    release_notes: Option<String>,
    sha256: Option<String>,
}

/// A validated manifest with trimmed string fields and an upper-case hex `sha256`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateManifest {
    pub version: String,
    pub download_url: String,
    pub size: u64,
    pub release_notes: Option<String>,
    pub sha256: String,
    /// The decoded file name of `download_url` (the package name on every content base).
    pub file_name: String,
}

impl UpdateManifest {
    /// Mirrors `ValidateManifest` but trims string fields first, because the live manifests carry a leading space in `sha256` (65 characters) that an untrimmed length check would reject.
    pub fn parse(bytes: &[u8]) -> Result<Self, UpdateError> {
        let raw: RawManifest = serde_json::from_slice(bytes)
            .map_err(|e| UpdateError::InvalidManifest(format!("not a manifest: {e}")))?;
        Self::validate(raw)
    }

    fn validate(raw: RawManifest) -> Result<Self, UpdateError> {
        let invalid = |what: &str| UpdateError::InvalidManifest(what.to_owned());
        let trimmed =
            |value: Option<String>| value.map(|v| v.trim().to_owned()).unwrap_or_default();
        let version = trimmed(raw.version);
        let download_url = trimmed(raw.download_url);
        let sha256 = trimmed(raw.sha256);
        if version.is_empty() {
            return Err(invalid("version is empty"));
        }
        if download_url.is_empty() {
            return Err(invalid("download_url is empty"));
        }
        let size = raw
            .size
            .and_then(|s| u64::try_from(s).ok())
            .filter(|s| *s > 0)
            .ok_or_else(|| invalid("size must be positive"))?;
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("sha256 must be 64 hexadecimal digits"));
        }
        let url = Url::parse(&download_url).map_err(|_| invalid("download_url is not absolute"))?;
        if url.scheme() != "https" {
            return Err(invalid("download_url must use https"));
        }
        let decoded = percent_decode_str(url.path())
            .decode_utf8_lossy()
            .into_owned();
        let file_name = fsutil::file_name_of(&decoded).to_owned();
        if file_name.trim().is_empty() {
            return Err(invalid("download_url has no file name"));
        }
        let release_notes = raw
            .release_notes
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty());
        Ok(Self {
            version,
            download_url,
            size,
            release_notes,
            sha256: sha256.to_ascii_uppercase(),
            file_name,
        })
    }

    /// Mirrors `GetReleaseIdentity`: the `version` group of the pattern matched against the download URL, else `version`.
    pub fn release_identity(&self, settings: &UpdaterSettings) -> String {
        RegexBuilder::new(&settings.release_identity.download_url_pattern)
            .case_insensitive(true)
            .build()
            .ok()
            .and_then(|regex| {
                regex
                    .captures(&self.download_url)
                    .and_then(|c| c.name("version"))
                    .map(|m| m.as_str().to_owned())
            })
            .filter(|identity| !identity.trim().is_empty())
            .unwrap_or_else(|| self.version.clone())
    }
}

/// Mirrors `FindPatchNotesUriAsync`: the URL templates, then the manifest's `release_notes`, deduplicated case-insensitively and limited to https.
pub fn patch_notes_candidates(
    settings: &UpdaterSettings,
    identity: &str,
    release_notes: Option<&str>,
) -> Vec<Url> {
    let mut seen = Vec::<String>::new();
    let mut out = Vec::new();
    let notes = release_notes
        .and_then(|n| Url::parse(n).ok())
        .filter(|u| u.scheme() == "https")
        .map(String::from);
    // The feed's own listing page comes last, so a release without a note still opens a real page.
    let listing = settings
        .content_sources
        .patch_notes_feed_url
        .strip_suffix(".json")
        .map(str::to_string);
    for candidate in settings
        .patch_notes_urls(identity)
        .into_iter()
        .chain(notes)
        .chain(listing)
    {
        let key = candidate.to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        if let Ok(url) = Url::parse(&candidate)
            && url.scheme() == "https"
        {
            out.push(url);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "A4D0C1B2A4D0C1B2A4D0C1B2A4D0C1B2A4D0C1B2A4D0C1B2A4D0C1B2A4D0B6E5";

    fn json(version: &str, url: &str, size: i64, sha: &str) -> String {
        format!(
            r#"{{"version":"{version}","download_url":"{url}","size":{size},"release_notes":null,"sha256":"{sha}"}}"#
        )
    }

    fn settings() -> UpdaterSettings {
        UpdaterSettings::load_validated().unwrap()
    }

    #[test]
    fn a_leading_space_in_the_hash_is_trimmed() {
        let manifest = UpdateManifest::parse(
            json(
                " 1.2 ",
                " https://cdn.example/GeneralsOnline_portable_123456.zip ",
                10,
                &format!(" {}", SHA.to_lowercase()),
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(manifest.sha256, SHA);
        assert_eq!(manifest.version, "1.2");
        assert_eq!(manifest.file_name, "GeneralsOnline_portable_123456.zip");
        assert_eq!(manifest.release_identity(&settings()), "123456");
    }

    #[test]
    fn invalid_values_are_rejected() {
        let ok = "https://cdn.example/a.zip";
        for bad in [
            json("", ok, 1, SHA),
            json("1", "", 1, SHA),
            json("1", ok, 0, SHA),
            json("1", ok, -5, SHA),
            json("1", ok, 1, &SHA[1..]),
            json("1", ok, 1, &format!("{}Z", &SHA[1..])),
            json("1", "http://cdn.example/a.zip", 1, SHA),
            json("1", "cdn.example/a.zip", 1, SHA),
            json("1", "https://cdn.example/dir/", 1, SHA),
            r#"{"Version":"1"}"#.to_owned(),
            "[]".to_owned(),
            "not json".to_owned(),
        ] {
            assert!(UpdateManifest::parse(bad.as_bytes()).is_err(), "{bad}");
        }
        let missing_hash = r#"{"version":"1","download_url":"https://x/a.zip","size":1}"#;
        assert!(UpdateManifest::parse(missing_hash.as_bytes()).is_err());
    }

    #[test]
    fn identity_falls_back_to_the_version() {
        let s = settings();
        let parse = |url: &str| UpdateManifest::parse(json("v9", url, 1, SHA).as_bytes()).unwrap();
        assert_eq!(
            parse("https://h/GENERALSONLINE_PORTABLE_240117_QFE2.ZIP").release_identity(&s),
            "240117_QFE2"
        );
        assert_eq!(parse("https://h/other.zip").release_identity(&s), "v9");
        // Percent-encoded names decode for the package file name.
        assert_eq!(
            parse("https://h/dir/pkg%20one.zip").file_name,
            "pkg one.zip"
        );
    }

    #[test]
    fn patch_notes_candidates_are_https_and_deduplicated() {
        let mut s = settings();
        s.content_sources.patch_notes_feed_url = String::new();
        let urls: Vec<String> = patch_notes_candidates(
            &s,
            "240117_QFE2",
            Some("https://WWW.generals.online/updates/240117"),
        )
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            urls,
            [
                "https://www.generals.online/updates/240117",
                "https://go.oldanal.com/updates/240117",
                "https://go.killtoll.dad/updates/240117",
                "https://go.youbantoo.club/updates/240117",
                "https://generals.online/updates/240117"
            ]
        );
        let with_notes = patch_notes_candidates(&s, "1", Some("https://notes.example/x"));
        assert_eq!(with_notes.len(), 6);
        assert_eq!(
            patch_notes_candidates(&s, "1", Some("http://notes.example/x")).len(),
            5
        );
    }

    #[test]
    fn patch_notes_candidates_end_with_the_feed_listing() {
        let mut s = settings();
        s.content_sources.patch_notes_feed_url = "https://www.generals.online/updates.json".into();
        let urls = patch_notes_candidates(&s, "240117", None);
        assert_eq!(
            urls.last().map(Url::as_str),
            Some("https://www.generals.online/updates")
        );
        s.content_sources.patch_notes_feed_url = String::new();
        assert_eq!(patch_notes_candidates(&s, "240117", None).len(), 5);
    }
}
