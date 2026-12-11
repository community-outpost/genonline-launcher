//! The catalog of one game: its index (`ReposModificationData*.yaml`) and every manifest it lists,
//! fetched only when the caller asks.

use super::{CatalogError, Item, Kind, S3Credentials, S3Location};
use crate::{game::detect::Game, platform::log, updater::Cancel};
use serde::Deserialize;
use std::{
    io::Read,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const ZERO_HOUR_INDEX: &str = "https://raw.githubusercontent.com/p0ls3r/GenLauncherModsData/master/ReposModificationDataZH3.yaml";
const GENERALS_INDEX: &str = "https://raw.githubusercontent.com/p0ls3r/GenLauncherModsData/master/ReposModificationDataGenerals3.yaml";
/// A catalog index or manifest is a few KiB.
const DOCUMENT_LIMIT: u64 = 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const PARALLEL_FETCHES: usize = 6;

pub fn index_url(game: Game) -> &'static str {
    match game {
        Game::ZeroHour => ZERO_HOUR_INDEX,
        Game::Generals => GENERALS_INDEX,
    }
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub items: Vec<Item>,
    /// The manifests that could not be fetched or read, skipped.
    pub skipped: Vec<String>,
}

impl Catalog {
    /// The catalog's item with the same name and kind as `item`.
    pub fn find(&self, item: &Item) -> Option<&Item> {
        self.items.iter().find(|known| {
            known.kind == item.kind && super::slug(&known.name) == super::slug(&item.name)
        })
    }
}

#[derive(Deserialize)]
struct Index {
    #[serde(rename = "modDatas")]
    mods: Option<Vec<IndexMod>>,
    #[serde(rename = "originalGameAddons")]
    addons: Option<Vec<String>>,
    #[serde(rename = "originalGamePatches")]
    patches: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct IndexMod {
    #[serde(rename = "ModName")]
    name: Option<String>,
    #[serde(rename = "ModLink")]
    link: Option<String>,
    #[serde(rename = "ModPatches")]
    patches: Option<Vec<String>>,
    #[serde(rename = "ModAddons")]
    addons: Option<Vec<String>>,
}

/// A manifest. Its S3 keys go only into [`S3Credentials`]: the secret never leaves memory; the
/// access key id and a request signature are sent with a signed listing request.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest {
    modification_type: Option<String>,
    name: Option<String>,
    version: Option<String>,
    simple_download_link: Option<String>,
    #[serde(rename = "UIImageSourceLink")]
    image: Option<String>,
    discord_link: Option<String>,
    #[serde(rename = "ModDBLink")]
    moddb_link: Option<String>,
    news_link: Option<String>,
    support_link: Option<String>,
    #[serde(rename = "S3HostLink")]
    s3_host: Option<String>,
    #[serde(rename = "S3BucketName")]
    s3_bucket: Option<String>,
    #[serde(rename = "S3FolderName")]
    s3_folder: Option<String>,
    #[serde(rename = "S3HostPublicKey")]
    s3_public_key: Option<String>,
    #[serde(rename = "S3HostSecretKey")]
    s3_secret_key: Option<String>,
    deprecated: Option<String>,
}

/// A manifest the index lists, with the name of the mod it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Child {
    pub url: String,
    /// The index's name of the mod; `None` for a mod and for the original game's add-ons and
    /// patches.
    pub parent: Option<String>,
    /// The manifest of that mod.
    pub parent_url: Option<String>,
}

fn yaml_error(error: impl std::fmt::Display) -> CatalogError {
    CatalogError::Parse(error.to_string())
}

/// Reads YAML. An error tells only where it is: its message may quote lines, and a manifest's
/// lines include its S3 secret.
fn from_yaml<T: serde::de::DeserializeOwned>(yaml: &str) -> Result<T, CatalogError> {
    serde_saphyr::from_str(yaml).map_err(|error: serde_saphyr::Error| {
        CatalogError::Parse(match error.location() {
            Some(at) => format!("YAML error at line {} column {}", at.line(), at.column()),
            None => "YAML error".to_owned(),
        })
    })
}

/// The manifests an index lists: each mod, then its patches and add-ons, then the original game's.
/// Duplicates keep their first place.
pub fn parse_index(yaml: &str) -> Result<Vec<Child>, CatalogError> {
    let index: Index = from_yaml(yaml)?;
    let mut children: Vec<Child> = Vec::new();
    let mut push = |url: String, parent: Option<(String, Option<String>)>| {
        if !url.trim().is_empty() && !children.iter().any(|known| known.url == url) {
            let (parent, parent_url) = parent.unzip();
            children.push(Child {
                url,
                parent,
                parent_url: parent_url.flatten(),
            });
        }
    };
    for entry in index.mods.unwrap_or_default() {
        let name = entry.name.unwrap_or_default();
        if let Some(link) = &entry.link {
            push(link.clone(), None);
        }
        for url in entry
            .patches
            .unwrap_or_default()
            .into_iter()
            .chain(entry.addons.unwrap_or_default())
        {
            push(url, Some((name.clone(), entry.link.clone())));
        }
    }
    for url in index
        .patches
        .unwrap_or_default()
        .into_iter()
        .chain(index.addons.unwrap_or_default())
    {
        push(url, None);
    }
    Ok(children)
}

fn text(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The item a manifest describes. Advertising and unknown types give `None`.
pub fn parse_manifest(
    yaml: &str,
    url: &str,
    parent: Option<String>,
) -> Result<Option<Item>, CatalogError> {
    let manifest: Manifest = from_yaml(yaml)?;
    let kind = match text(manifest.modification_type).as_deref() {
        Some("Mod") => Kind::Mod,
        Some("Addon") => Kind::Addon,
        Some("Patch") => Kind::Patch,
        _ => return Ok(None),
    };
    let name = text(manifest.name).ok_or_else(|| CatalogError::Parse("no Name".into()))?;
    let s3 = match (
        text(manifest.s3_host),
        text(manifest.s3_bucket),
        text(manifest.s3_folder),
    ) {
        (Some(host), Some(bucket), Some(folder)) => Some(S3Location {
            credentials: match (text(manifest.s3_public_key), text(manifest.s3_secret_key)) {
                (Some(access_key), Some(secret_key)) => Some(S3Credentials {
                    access_key,
                    secret_key,
                }),
                // The shared pair only ever signs for the GenLauncher backend it belongs to.
                _ => S3Credentials::shared_for(&host),
            },
            host,
            bucket,
            folder,
        }),
        _ => None,
    };
    Ok(Some(Item {
        kind,
        name,
        version: text(manifest.version).unwrap_or_else(|| "0".to_owned()),
        parent: if kind == Kind::Mod { None } else { parent },
        manifest_url: url.to_owned(),
        download_link: text(manifest.simple_download_link),
        image: text(manifest.image),
        discord: text(manifest.discord_link),
        moddb: text(manifest.moddb_link),
        news: text(manifest.news_link),
        support: text(manifest.support_link),
        s3,
        deprecated: text(manifest.deprecated)
            .is_some_and(|value| value.eq_ignore_ascii_case("true")),
    }))
}

/// Reads a small text document over HTTPS.
fn get_text(client: &reqwest::blocking::Client, url: &str) -> Result<String, CatalogError> {
    let url = reqwest::Url::parse(url).map_err(yaml_error)?;
    if url.scheme() != "https" {
        return Err(CatalogError::Fetch(format!("not https: {url}")));
    }
    let response = client
        .get(url)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .map_err(|error| CatalogError::Fetch(error.to_string()))?;
    if !response.status().is_success() {
        return Err(CatalogError::Http(response.status().as_u16()));
    }
    let mut body = Vec::new();
    response
        .take(DOCUMENT_LIMIT + 1)
        .read_to_end(&mut body)
        .map_err(|error| CatalogError::Fetch(error.to_string()))?;
    if body.len() as u64 > DOCUMENT_LIMIT {
        return Err(CatalogError::TooLarge);
    }
    String::from_utf8(body).map_err(yaml_error)
}

/// Fetches the catalog of `game`: the index, then up to six manifests at a time. A manifest that
/// cannot be fetched or read is skipped and named in [`Catalog::skipped`].
pub fn fetch(game: Game, cancel: &Cancel) -> Result<Catalog, CatalogError> {
    let client = super::source::client()?;
    let children = parse_index(&get_text(&client, index_url(game))?)?;
    fetch_children(&children, cancel, |url| get_text(&client, url))
}

type ManifestResult = Result<Option<Item>, CatalogError>;

/// Fetches and parses `children` with up to six workers, keeping the index order.
fn fetch_children(
    children: &[Child],
    cancel: &Cancel,
    get: impl Fn(&str) -> Result<String, CatalogError> + Sync,
) -> Result<Catalog, CatalogError> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, ManifestResult)>> = Mutex::default();
    std::thread::scope(|scope| {
        for _ in 0..PARALLEL_FETCHES.min(children.len()) {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::SeqCst);
                    let Some(child) = children.get(at) else { break };
                    if cancel.is_cancelled() {
                        break;
                    }
                    let result = get(&child.url)
                        .and_then(|yaml| parse_manifest(&yaml, &child.url, child.parent.clone()));
                    results
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((at, result));
                }
            });
        }
    });
    if cancel.is_cancelled() {
        return Err(CatalogError::Cancelled);
    }
    let mut results = results.into_inner().unwrap_or_else(|e| e.into_inner());
    results.sort_by_key(|(at, _)| *at);
    let mut catalog = Catalog::default();
    // An add-on names its mod as the index does; the mod's own manifest name is what is shown.
    let mut mod_names: Vec<(&str, String)> = Vec::new();
    for (at, result) in results {
        let child = &children[at];
        match result {
            Ok(Some(mut item)) => {
                if item.kind == Kind::Mod {
                    mod_names.push((&child.url, item.name.clone()));
                } else if let Some((_, name)) = child
                    .parent_url
                    .as_deref()
                    .and_then(|url| mod_names.iter().find(|(known, _)| *known == url))
                {
                    item.parent = Some(name.clone());
                }
                catalog.items.push(item);
            }
            Ok(None) => {}
            Err(error) => {
                log::warning(
                    "Catalog",
                    &format!("Skipped the manifest {:?}: {error}", child.url),
                );
                catalog.skipped.push(child.url.clone());
            }
        }
    }
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZH: &str = include_str!("testdata/zh.yaml");
    const GENERALS: &str = include_str!("testdata/generals.yaml");

    #[test]
    fn the_index_lists_mods_then_their_patches_and_add_ons() {
        let children = parse_index(ZH).unwrap();
        assert_eq!(children[0].url, "https://example.test/rotr.yaml");
        assert_eq!(children[0].parent, None);
        assert_eq!(children[1].url, "https://example.test/rotr-patch.yaml");
        assert_eq!(children[1].parent.as_deref(), Some("Rise Of The Reds"));
        assert_eq!(children[2].url, "https://example.test/rotr-addon.yaml");
        assert!(children.iter().all(|child| !child.url.contains("AdvData")));
        assert_eq!(parse_index(GENERALS).unwrap().len(), 2);
        assert!(parse_index("modDatas: [").is_err());
    }

    #[test]
    fn a_manifest_without_keys_falls_back_to_the_shared_pair() {
        let yaml = "ModificationType: Mod\nName: Keyless\nVersion: '1'\nS3HostLink: gen.insave.ovh:9000\n\
                    S3BucketName: bucket\nS3FolderName: folder\nS3HostPublicKey: ''\nS3HostSecretKey: ''\n";
        let item = parse_manifest(yaml, "https://example.test/keyless.yaml", None)
            .unwrap()
            .unwrap();
        let credentials = item.s3.unwrap().credentials;
        assert_eq!(credentials, Some(S3Credentials::shared()));
        assert_eq!(
            S3Credentials::shared_for("GEN.insave.ovh"),
            Some(S3Credentials::shared())
        );
        assert_eq!(S3Credentials::shared_for("evil.test:9000"), None);
        assert_eq!(S3Credentials::shared_for("gen.insave.ovh.evil.test"), None);
        assert_eq!(format!("{credentials:?}"), "Some(<redacted>)");
    }

    #[test]
    fn manifests_become_items_and_their_keys_are_never_recorded_or_shown() {
        let item = parse_manifest(
            include_str!("testdata/m/ofs.yaml"),
            "https://example.test/ofs.yaml",
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(item.kind, Kind::Mod);
        assert_eq!(item.name, "Operation Firestorm");
        assert_eq!(item.version, "Alpha 0.3.18.1");
        assert_eq!(item.id(), "operation-firestorm@alpha-0.3.18.1");
        let s3 = item.s3.clone().unwrap();
        assert_eq!(
            (s3.host.as_str(), s3.bucket.as_str(), s3.folder.as_str()),
            (
                "gen.insave.ovh:9000",
                "operationfirestorm",
                "ofs-individual-files"
            )
        );
        assert_eq!(
            s3.credentials,
            Some(S3Credentials {
                access_key: "TESTKEY".into(),
                secret_key: "TESTSECRET".into(),
            })
        );
        assert_eq!(item.news, None, "empty strings are no link");
        // Neither the record nor any debug output carries a key.
        let record = serde_json::to_string(&item).unwrap();
        let debug = format!("{item:?} {s3:?} {:#?}", s3.credentials);
        for text in [&record, &debug] {
            assert!(
                !text.contains("TESTKEY") && !text.contains("TESTSECRET"),
                "{text}"
            );
        }
        assert!(debug.contains("<redacted>"));
        let back: Item = serde_json::from_str(&record).unwrap();
        assert_eq!(back.s3.unwrap().credentials, None);
    }

    /// A parse error points at the line, never quotes it: the line above may be a key.
    #[test]
    fn parse_errors_never_quote_the_manifest() {
        let yaml = "ModificationType: Mod\nName: Leak\nS3HostSecretKey: TESTSECRET\nVersion: [1, 2]\nS3HostPublicKey: TESTKEY\n";
        let error = parse_manifest(yaml, "u", None).unwrap_err().to_string();
        assert!(
            !error.contains("TESTSECRET") && !error.contains("TESTKEY"),
            "{error}"
        );
        assert!(error.contains("line 4"), "{error}");
        let error = parse_index("modDatas:\n- ModName: TESTSECRET\n  ModLink: [\n")
            .unwrap_err()
            .to_string();
        assert!(!error.contains("TESTSECRET"), "{error}");
    }

    #[test]
    fn odd_manifests_still_read() {
        // A number as the version, a space before the colon, an empty link, Deprecated.
        let item = parse_manifest(
            include_str!("testdata/m/odd.yaml"),
            "https://example.test/odd.yaml",
            Some("Rise Of The Reds".into()),
        )
        .unwrap()
        .unwrap();
        assert_eq!(item.kind, Kind::Addon);
        assert_eq!(item.version, "1.10");
        assert_eq!(item.parent.as_deref(), Some("Rise Of The Reds"));
        assert_eq!(item.download_link, None);
        assert_eq!(
            item.support.as_deref(),
            Some("https://example.test/support")
        );
        assert!(item.deprecated);
        assert_eq!(item.s3, None, "no bucket name");
        // Advertising is no item, garbage is an error.
        assert_eq!(
            parse_manifest(include_str!("testdata/m/advertising.yaml"), "u", None).unwrap(),
            None
        );
        assert!(parse_manifest("Name: [", "u", None).is_err());
        assert!(parse_manifest("ModificationType: Mod\n", "u", None).is_err());
    }

    /// An add-on names its mod as the mod's own manifest does, not as the index does.
    #[test]
    fn add_ons_name_their_mod_by_its_manifest() {
        let children = parse_index(ZH).unwrap();
        let catalog = fetch_children(&children, &Cancel::new(), |url| {
            Ok(match url {
                "https://example.test/rotr.yaml" => {
                    "ModificationType: Mod\nName: Rise of the Reds\nVersion: 1.87\n"
                }
                "https://example.test/rotr-addon.yaml" => {
                    "ModificationType: Addon\nName: HUD\nVersion: 1\n"
                }
                _ => "ModificationType: Advertising\n",
            }
            .to_owned())
        })
        .unwrap();
        assert_eq!(catalog.items.len(), 2);
        assert_eq!(catalog.items[1].parent.as_deref(), Some("Rise of the Reds"));
    }

    #[test]
    fn dead_manifests_are_skipped_and_the_order_is_kept() {
        let children: Vec<Child> = (0..20)
            .map(|n| Child {
                url: format!("https://example.test/{n}.yaml"),
                parent: None,
                parent_url: None,
            })
            .collect();
        let catalog = fetch_children(&children, &Cancel::new(), |url| {
            let n: usize = url
                .trim_start_matches("https://example.test/")
                .trim_end_matches(".yaml")
                .parse()
                .unwrap();
            if n % 7 == 3 {
                Err(CatalogError::Http(404))
            } else {
                Ok(format!(
                    "ModificationType: Mod\nName: Mod {n}\nVersion: 1\n"
                ))
            }
        })
        .unwrap();
        assert_eq!(catalog.skipped.len(), 3);
        let names: Vec<_> = catalog.items.iter().map(|item| item.name.clone()).collect();
        let expected: Vec<_> = (0..20)
            .filter(|n| n % 7 != 3)
            .map(|n| format!("Mod {n}"))
            .collect();
        assert_eq!(names, expected);

        let cancel = Cancel::new();
        cancel.cancel();
        assert!(matches!(
            fetch_children(&children, &cancel, |_| Ok(String::new())),
            Err(CatalogError::Cancelled)
        ));
    }
}
