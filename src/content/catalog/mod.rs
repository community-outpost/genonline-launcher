//! The GenLauncher mod catalog: p0ls3r's GenLauncherModsData read as it is, with each mod's own
//! manifest. It is not signed by Generals Online.
//!
//! Nothing here runs on its own: the catalog is fetched, and a mod installed or deleted, only when
//! the caller asks. A mod is installed as `<game folder>\mods\<slug>@<version>\` with a
//! `catalog.json` record ([`installed`]), and loads as a folder entry of `data.include` through
//! the profile ([`crate::game::profiles::Profile::catalog`]). Buckets are listed anonymously; the
//! S3 keys a manifest publishes (or GenLauncher's shared read-only pair) sign a listing the bucket refuses otherwise, and are never
//! written, logged or shown. The secret never leaves memory; the access key id and a request
//! signature are sent with that listing request, over plain HTTP as the bucket host has no HTTPS
//! listing (the keys are public in the manifests anyway).

mod check;
pub mod feed;
pub mod install;
pub mod installed;
pub mod source;

pub use check::check;
pub use feed::{Catalog, fetch};
pub use install::{Phase, Progress, install};
pub use installed::{Installed, available_update, delete, list_installed};
pub use source::{Link, installable, simple_link};

use serde::{Deserialize, Serialize};
use std::{fmt, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// A total conversion. Enabling it turns the community patch off in the profile.
    Mod,
    Addon,
    Patch,
}

/// An anonymous S3 bucket folder that holds the mod's files one by one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3Location {
    /// `host[:port]`, without a scheme.
    pub host: String,
    pub bucket: String,
    pub folder: String,
    /// Never serialized, so `catalog.json` holds no key.
    #[serde(skip)]
    pub credentials: Option<S3Credentials>,
}

/// The S3 keys a manifest publishes. Debug prints `<redacted>`; there is no Display or Serialize.
#[derive(Clone, PartialEq, Eq)]
pub struct S3Credentials {
    pub(crate) access_key: String,
    pub(crate) secret_key: String,
}

impl S3Credentials {
    /// The read-only key pair of the original GenLauncher backend, used when a manifest names none
    /// (every manifest today). The original GenLauncher and GenLauncherGO ship it in their clients
    /// too; only the backend owner can rotate it.
    pub(crate) fn shared() -> Self {
        Self {
            access_key: "S58TYR9ISEZV8PBP8QG1".into(),
            secret_key: "b2RU1oqVU5toJRnb4gODrXX8sBSgoLcHRX6qPWxj".into(),
        }
    }

    /// [`Self::shared`] when `host` (`host[:port]`) is the GenLauncher bucket host, else `None`.
    pub(crate) fn shared_for(host: &str) -> Option<Self> {
        let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
        name.eq_ignore_ascii_case(SHARED_KEY_HOST)
            .then(Self::shared)
    }
}

/// The host of the GenLauncher backend's buckets, the only host the shared pair signs for.
const SHARED_KEY_HOST: &str = "gen.insave.ovh";

impl fmt::Debug for S3Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// One mod, add-on or patch of the catalog, as its manifest describes it. The `catalog.json` record
/// of an installed version holds it next to the list of its files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub kind: Kind,
    pub name: String,
    pub version: String,
    /// The name of the mod an add-on or patch belongs to. `None` for a mod and for the add-ons and
    /// patches of the original game.
    pub parent: Option<String>,
    /// The manifest this item was read from.
    pub manifest_url: String,
    /// The manifest's direct download link, as written there.
    pub download_link: Option<String>,
    pub image: Option<String>,
    pub discord: Option<String>,
    pub moddb: Option<String>,
    pub news: Option<String>,
    pub support: Option<String>,
    pub s3: Option<S3Location>,
    #[serde(default)]
    pub deprecated: bool,
}

impl Item {
    /// `<slug>@<version slug>`: the folder name in `mods\` and the entry in a profile.
    pub fn id(&self) -> String {
        crate::game::layout::version_folder_name(&slug(&self.name), &slug(&self.version))
    }

    /// The page where the player can get the item by hand, for a link the launcher cannot
    /// download.
    pub fn author_page(&self) -> Option<&str> {
        [&self.moddb, &self.discord, &self.news, &self.support]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .find(|link| link.starts_with("https://") || link.starts_with("http://"))
    }
}

/// Lower case letters and digits, `.` kept, every other run of characters one `-`, so the result
/// is a plain folder name.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() || c == '.' {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out
        .trim_matches(['-', '.'])
        .chars()
        .take(64)
        .collect::<String>()
        .trim_end_matches(['-', '.'])
        .to_owned();
    if out.is_empty() {
        "mod".to_owned()
    } else {
        out
    }
}

/// Why fetching the catalog, installing or deleting failed. The UI words each kind.
#[derive(Debug)]
pub enum CatalogError {
    Cancelled,
    /// The host could not be reached or the transfer broke off.
    Fetch(String),
    /// The host answered with this HTTP status.
    Http(u16),
    /// The host refuses automatic downloads (OneDrive answers 403): offer the author's page.
    HostRefused(String),
    /// The link is a web page (ModDB), to open in the browser.
    OpenInBrowser(String),
    /// The item has no download the launcher can use.
    NoDownload,
    /// A catalog, manifest or bucket listing could not be read.
    Parse(String),
    /// The download is not a zip, 7z, rar or BIG file, for example a web page.
    NotAnArchive,
    /// Encrypted, split or with an unsupported compression method.
    Unsupported(String),
    /// A link, a path that leaves the folder, a bad name or a duplicate entry.
    Unsafe(String),
    /// Over the size or entry limits.
    TooLarge,
    /// A file does not match the size or checksum it was listed with.
    Corrupt(String),
    /// Nothing in the download looks like game data.
    NoContent,
    AlreadyInstalled(String),
    NotInstalled(String),
    /// This item (its id) is already being installed, checked or deleted by this launcher; the
    /// second one stops before touching its files.
    Busy(String),
    DiskFull(String),
    Io(io::Error),
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "cancelled"),
            Self::Fetch(detail) => write!(f, "download failed: {detail}"),
            Self::Http(status) => write!(f, "HTTP {status}"),
            Self::HostRefused(url) => write!(f, "the host refuses downloads: {url}"),
            Self::OpenInBrowser(url) => write!(f, "a web page, not a download: {url}"),
            Self::NoDownload => write!(f, "no download"),
            Self::Parse(detail) => write!(f, "unreadable: {detail}"),
            Self::NotAnArchive => write!(f, "not a zip, 7z, rar or BIG file"),
            Self::Unsupported(detail) => write!(f, "unsupported archive: {detail}"),
            Self::Unsafe(detail) => write!(f, "unsafe archive entry: {detail}"),
            Self::TooLarge => write!(f, "too large"),
            Self::Corrupt(detail) => write!(f, "damaged download: {detail}"),
            Self::NoContent => write!(f, "no game data found"),
            Self::AlreadyInstalled(id) => write!(f, "{id} is already installed"),
            Self::NotInstalled(id) => write!(f, "{id:?} is not an installed catalog item"),
            Self::Busy(id) => write!(f, "{id} is being installed, checked or deleted"),
            Self::DiskFull(detail) => write!(f, "the disk is full: {detail}"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for CatalogError {}

impl From<io::Error> for CatalogError {
    fn from(error: io::Error) -> Self {
        if crate::updater::diskspace::is_disk_full(&error) {
            Self::DiskFull(error.to_string())
        } else {
            Self::Io(error)
        }
    }
}

impl From<crate::updater::UpdateError> for CatalogError {
    fn from(error: crate::updater::UpdateError) -> Self {
        match error {
            crate::updater::UpdateError::Cancelled => Self::Cancelled,
            full @ crate::updater::UpdateError::NotEnoughSpace { .. } => {
                Self::DiskFull(full.to_string())
            }
            other => Self::Unsafe(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_plain_folder_names() {
        assert_eq!(slug("Rise Of The Reds"), "rise-of-the-reds");
        assert_eq!(slug("Alpha 0.3.18.1"), "alpha-0.3.18.1");
        assert_eq!(slug("..\\..\\evil:name"), "evil-name");
        assert_eq!(slug("Беларусь 1.0"), "беларусь-1.0");
        assert_eq!(slug("con"), "con");
        assert_eq!(slug("   "), "mod");
        assert_eq!(slug("..."), "mod");
        for text in ["a.", "x/y", "<>|?*", "a\u{1}b", "1.0 ."] {
            assert!(crate::game::profiles::is_entry_name(&slug(text)), "{text}");
        }
        assert_eq!(slug(&"a".repeat(200)).len(), 64);
    }
}
