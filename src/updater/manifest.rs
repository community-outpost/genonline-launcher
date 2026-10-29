//! The CDN update manifest (spec 4.1, `Models/UpdateManifest.cs`) and the identities and links
//! derived from it (spec 4.3 and 4.4).

use super::UpdateError;
use crate::{config::UpdaterSettings, fsutil};
use percent_encoding::percent_decode_str;
use regex::RegexBuilder;
use serde::Deserialize;
use url::Url;

/// Property names are case-sensitive, like the default `JsonSerializer` options. Every field is
/// optional here so a missing one is reported by validation rather than as a parse error. Unknown
/// properties are ignored, as in C# (`JsonSerializer.Deserialize<UpdateManifest>(json)` with the
/// default options, `LauncherUpdateService.cs`), so `required` does not break the C# launcher.
#[derive(Deserialize)]
struct RawManifest {
    version: Option<String>,
    download_url: Option<String>,
    size: Option<i64>,
    release_notes: Option<String>,
    sha256: Option<String>,
    /// Rust-only extension (the C# record has no such property). A non-boolean is a parse error.
    required: Option<bool>,
}

/// A validated manifest. String fields are trimmed; `sha256` is upper-case hex.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateManifest {
    pub version: String,
    pub download_url: String,
    pub size: u64,
    pub release_notes: Option<String>,
    pub sha256: String,
    /// The decoded file name of `download_url` (the package name on every content base).
    pub file_name: String,
    /// The online service needs this version, so "Play without updating" is not offered.
    /// Absent or `null` is `false`, which is what every live manifest means.
    pub required: bool,
}

impl UpdateManifest {
    /// Parses and validates (`ValidateManifest`, `LauncherUpdateService.cs:102-114`).
    ///
    /// Deviation: string fields are trimmed before validation, and the hash must be 64 hex
    /// digits. The live manifests carry `"sha256": " A4D0..."` (a leading space, 65 characters),
    /// which the C# length check rejects.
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
            required: raw.required.unwrap_or(false),
        })
    }

    /// `GetReleaseIdentity`: the `version` group of `download_url_pattern` (case-insensitive)
    /// matched against the download URL, else `version`.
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

/// `FindPatchNotesUriAsync` candidates: both templates (version URL-escaped), then the manifest's
/// `release_notes` if it is an absolute https URL. Deduplicated case-insensitively, https only.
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
    for candidate in settings.patch_notes_urls(identity).into_iter().chain(notes) {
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
    fn required_is_optional_and_boolean() {
        let with = |field: &str| {
            let base = json("1", "https://cdn.example/a.zip", 1, SHA);
            let extra = if field.is_empty() {
                String::new()
            } else {
                format!(",{field}")
            };
            UpdateManifest::parse(base.replacen('}', &format!("{extra}}}"), 1).as_bytes())
        };
        assert!(!with("").unwrap().required);
        assert!(!with(r#""required":null"#).unwrap().required);
        assert!(!with(r#""required":false"#).unwrap().required);
        assert!(with(r#""required":true"#).unwrap().required);
        for bad in [
            r#""required":"true""#,
            r#""required":1"#,
            r#""Required":"x""#,
        ] {
            let result = with(bad);
            // A differently cased name is an unknown property (ignored), like in C#.
            assert_eq!(result.is_err(), !bad.starts_with(r#""Required""#), "{bad}");
        }
        let error = with(r#""required":"yes""#).unwrap_err().to_string();
        assert!(error.contains("not a manifest"), "{error}");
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
        let s = settings();
        let urls: Vec<String> = patch_notes_candidates(
            &s,
            "240117_QFE2",
            Some("https://WWW.playgenerals.online/patchnotes/240117"),
        )
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            urls,
            [
                "https://www.playgenerals.online/patchnotes/240117",
                "https://playgenerals.online/patchnotes/240117"
            ]
        );
        let with_notes = patch_notes_candidates(&s, "1", Some("https://notes.example/x"));
        assert_eq!(with_notes.len(), 3);
        assert_eq!(
            patch_notes_candidates(&s, "1", Some("http://notes.example/x")).len(),
            2
        );
    }
}
