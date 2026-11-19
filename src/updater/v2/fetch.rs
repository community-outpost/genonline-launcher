//! The HTTP side of the v2 check (PATCH_FORMAT 4.1, 6.1): every URL is a content base plus a
//! path built from checked ids, https only, no redirects, no proxy, size caps enforced from
//! Content-Length and while streaming, a connect timeout and a total time per request.

use super::{
    AREA, MAX_POINTER_BYTES, MAX_RELEASE_BYTES, MAX_SIGNATURE_BYTES, Outcome, PackManifest,
    PackPin, Pointer, SequenceStore, SignedBytes, Target, TrustedKeys, V2Game, Verdict,
    classify_pointer, parse_client, parse_pack, pointer_shaped, safe_segment, sha256_matches,
};
use crate::{config::UpdaterSettings, selfupdate::Version, updater::client::USER_AGENT};
use chrono::{DateTime, Utc};
use reqwest::{Client, StatusCode, redirect};
use std::{collections::BTreeSet, fmt, sync::Mutex, time::Duration};
use url::Url;

/// Time limits of the v2 requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// Connecting to a base (6.1: 10 s).
    pub connect: Duration,
    /// A whole pointer or signature request (6.1: 20 s).
    pub pointer: Duration,
    /// A whole release manifest request (up to 16 MiB).
    pub release: Duration,
    /// An object download that receives nothing for this long (headers or body) gives up on that
    /// base (objects can be gigabytes, so there is no total time).
    pub object_idle: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            pointer: Duration::from_secs(20),
            release: Duration::from_secs(60),
            object_idle: Duration::from_secs(30),
        }
    }
}

/// Why a request produced no body.
enum Failure {
    NotFound,
    Failed(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("HTTP 404"),
            Self::Failed(detail) => f.write_str(detail),
        }
    }
}

/// The v2 content check over the configured content bases.
#[derive(Clone)]
pub struct V2Client {
    pub(super) http: Client,
    pub(super) bases: Vec<Url>,
    pub(super) timing: Timing,
}

/// A base the check may use: https (http only to 127.0.0.1 in tests), a host, no credentials,
/// query or fragment, and a path ending in `/` so every request stays below it.
fn base_allowed(base: &Url, loopback_http: bool) -> bool {
    let scheme_ok = base.scheme() == "https"
        || (loopback_http && base.scheme() == "http" && base.host_str() == Some("127.0.0.1"));
    scheme_ok
        && base.host_str().is_some()
        && base.username().is_empty()
        && base.password().is_none()
        && base.query().is_none()
        && base.fragment().is_none()
        && base.path().ends_with('/')
}

/// Logs a configured base that [`base_allowed`] rejects, once per process.
fn log_rejected_once(base: &Url) {
    static LOGGED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let mut logged = LOGGED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if logged.insert(base.as_str().to_owned()) {
        crate::log::warning(
            AREA,
            &format!("The content base {base} is not a plain https URL; it is not used"),
        );
    }
}

/// `base` plus `path`, which must stay on the base's origin and below its path.
pub(super) fn below(base: &Url, path: &str) -> Option<Url> {
    let url = base.join(path).ok()?;
    (url.origin() == base.origin()
        && url.as_str().starts_with(base.as_str())
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

impl V2Client {
    /// The bases that are plain https URLs (others are dropped), with the default timing.
    pub fn new(bases: &[Url]) -> Result<Self, String> {
        let (allowed, rejected): (Vec<Url>, Vec<Url>) = bases
            .iter()
            .cloned()
            .partition(|base| base_allowed(base, false));
        rejected.iter().for_each(log_rejected_once);
        Self::build(allowed, Timing::default())
    }

    /// The v2 content bases of `updater.settings.json` (`content_sources.v2_base_urls`), never
    /// the legacy ones.
    pub fn from_settings(settings: &UpdaterSettings) -> Result<Self, String> {
        Self::new(&settings.v2_content_base_uris())
    }

    /// Tests only: also accepts `http://127.0.0.1` bases (a local scripted server).
    #[cfg(test)]
    pub(crate) fn loopback(bases: &[Url], timing: Timing) -> Self {
        let allowed = bases.iter().filter(|base| base_allowed(base, true));
        Self::build(allowed.cloned().collect(), timing).unwrap()
    }

    fn build(bases: Vec<Url>, timing: Timing) -> Result<Self, String> {
        crate::tls::ensure_provider();
        let http = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(timing.connect)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            bases,
            timing,
        })
    }

    /// The bases in the order they are tried.
    pub fn bases(&self) -> &[Url] {
        &self.bases
    }

    /// One GET of at most `limit` bytes within `total`. Only 2xx is a body; a redirect is a
    /// failure.
    async fn get(&self, url: &Url, limit: u64, total: Duration) -> Result<Vec<u8>, Failure> {
        let request = async {
            let failed = |e: reqwest::Error| Failure::Failed(e.to_string());
            let mut response = self.http.get(url.clone()).send().await.map_err(failed)?;
            let status = response.status();
            if status == StatusCode::NOT_FOUND {
                return Err(Failure::NotFound);
            }
            if !status.is_success() {
                return Err(Failure::Failed(format!("HTTP {status}")));
            }
            let too_large = || Failure::Failed(format!("the answer exceeds {limit} bytes"));
            if response.content_length().is_some_and(|n| n > limit) {
                return Err(too_large());
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(failed)? {
                if body.len() as u64 + chunk.len() as u64 > limit {
                    return Err(too_large());
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        };
        tokio::time::timeout(total, request)
            .await
            .unwrap_or_else(|_| Err(Failure::Failed(format!("no answer within {total:?}"))))
    }

    /// The signed content check of `game` on `channel` (PATCH_FORMAT 6.1 steps 2-4, 6.6, 6.7):
    /// the pointer is `v2/channels/<channel>/<game>.json` and its sequence is stored per channel
    /// and game. Without
    /// trusted keys nothing is fetched ([`Outcome::NotConfigured`]). Each base's pointer is
    /// classified and the check stops at the first valid one; its client and pack manifests may
    /// come from any base. The best class over all bases is returned. The pointer's sequence is
    /// stored only when the whole check is valid. The `execrc_60` gate is not consulted (13.3).
    pub async fn check(
        &self,
        channel: &str,
        game: V2Game,
        keys: &TrustedKeys,
        store: &SequenceStore,
        now: DateTime<Utc>,
        launcher: Version,
    ) -> Outcome {
        if !keys.is_configured() {
            return Outcome::NotConfigured;
        }
        if !safe_segment(channel) {
            return Outcome::Invalid(format!("{channel:?} is not a channel name"));
        }
        let stored = store.get(channel, game);
        let mut best: Option<Outcome> = None;
        for base in &self.bases {
            let outcome = match self.pointer(base, channel, game, keys, stored, now).await {
                Verdict::Valid(pointer) => {
                    let outcome = self.releases(base, pointer, keys, launcher).await;
                    if let Outcome::Valid(target) = &outcome
                        && let Err(error) = store.record(channel, game, target.pointer.sequence)
                    {
                        crate::log::warning(
                            AREA,
                            &format!(
                                "Could not store the {channel} {} pointer sequence: {error}",
                                game.machine_name()
                            ),
                        );
                    }
                    return outcome;
                }
                verdict => verdict.into_outcome(|_| unreachable!("handled above")),
            };
            if best.as_ref().is_none_or(|b| outcome.rank() > b.rank()) {
                best = Some(outcome);
            }
        }
        best.unwrap_or_else(|| Outcome::Unreachable("no content base is configured".into()))
    }

    /// One base's channel pointer of `game` and its signature.
    async fn pointer(
        &self,
        base: &Url,
        channel: &str,
        game: V2Game,
        keys: &TrustedKeys,
        stored: u64,
        now: DateTime<Utc>,
    ) -> Verdict<Pointer> {
        let path = format!("v2/channels/{channel}/{}.json", game.machine_name());
        let (Some(url), Some(signature_url)) =
            (below(base, &path), below(base, &format!("{path}.minisig")))
        else {
            return Verdict::Unreachable(format!("{base}: no pointer URL"));
        };
        let body = match self.get(&url, MAX_POINTER_BYTES, self.timing.pointer).await {
            Ok(body) => body,
            Err(failure) => return Verdict::Unreachable(format!("{url}: {failure}")),
        };
        if !pointer_shaped(&body) {
            return Verdict::Unreachable(format!("{url}: the answer is not a channel pointer"));
        }
        let signature = match self
            .get(&signature_url, MAX_SIGNATURE_BYTES, self.timing.pointer)
            .await
        {
            Ok(signature) => signature,
            Err(failure) => return Verdict::Unreachable(format!("{signature_url}: {failure}")),
        };
        match classify_pointer(&body, &signature, keys, channel, game, stored, now) {
            Verdict::Valid(pointer) => Verdict::Valid(pointer),
            Verdict::LauncherTooOld(detail) => Verdict::LauncherTooOld(format!("{url}: {detail}")),
            Verdict::Stale(detail) => Verdict::Stale(format!("{url}: {detail}")),
            Verdict::Unreachable(detail) => Verdict::Unreachable(format!("{url}: {detail}")),
            Verdict::Invalid(detail) => Verdict::Invalid(format!("{url}: {detail}")),
        }
    }

    /// The client manifest, then each official pack manifest the pointer names.
    async fn releases(
        &self,
        source: &Url,
        pointer: Pointer,
        keys: &TrustedKeys,
        launcher: Version,
    ) -> Outcome {
        let game = pointer.game.machine_name();
        let path = format!("v2/releases/{game}/client/{}.json", pointer.client.id);
        let (client, client_manifest) = match self
            .release(&path, &pointer.client.sha256, true, |body, signature| {
                parse_client(
                    body,
                    signature.unwrap_or_default(),
                    &pointer.client,
                    pointer.game,
                    keys,
                    launcher,
                )
            })
            .await
        {
            Verdict::Valid((client, body, signature)) => (
                client,
                SignedBytes {
                    body,
                    signature: signature.unwrap_or_default(),
                },
            ),
            verdict => return verdict.into_outcome(|_| unreachable!("handled above")),
        };
        let mut packs = Vec::with_capacity(pointer.packs.len());
        let mut pack_manifests = Vec::with_capacity(pointer.packs.len());
        for pin in &pointer.packs {
            let PackPin { name, id, .. } = pin;
            let path = format!("v2/releases/{game}/pack/{name}/{id}.json");
            match self
                .release(&path, &pin.sha256, false, |body, signature| {
                    parse_pack(
                        body,
                        signature,
                        pin,
                        pointer.game,
                        keys,
                        launcher,
                        &client.data_formats,
                    )
                })
                .await
            {
                Verdict::Valid((pack, body, signature)) => {
                    packs.push(pack);
                    pack_manifests.push(PackManifest { body, signature });
                }
                verdict => return verdict.into_outcome(|_| unreachable!("handled above")),
            }
        }
        Outcome::Valid(Box::new(Target {
            source: source.clone(),
            pointer,
            client,
            client_manifest,
            packs,
            pack_manifests,
        }))
    }

    /// One release manifest with fallback per request over every base: bytes that differ from
    /// the pin, a failed signature or a failed check move on to the next base. After all bases:
    /// invalid if any base served something invalid, else unreachable. A missing signature
    /// (404) is allowed only when it is optional.
    async fn release<T>(
        &self,
        path: &str,
        sha256: &str,
        signature_required: bool,
        verify: impl Fn(&[u8], Option<&[u8]>) -> Verdict<T>,
    ) -> Verdict<(T, Vec<u8>, Option<Vec<u8>>)> {
        let mut invalid: Option<String> = None;
        let mut unreachable = format!("{path}: no content base");
        for base in &self.bases {
            let (Some(url), Some(signature_url)) =
                (below(base, path), below(base, &format!("{path}.minisig")))
            else {
                continue;
            };
            let body = match self.get(&url, MAX_RELEASE_BYTES, self.timing.release).await {
                Ok(body) => body,
                Err(failure) => {
                    unreachable = format!("{url}: {failure}");
                    continue;
                }
            };
            if !sha256_matches(&body, sha256) {
                invalid = Some(format!(
                    "{url}: its SHA-256 differs from the channel pointer"
                ));
                continue;
            }
            let signature = match self
                .get(&signature_url, MAX_SIGNATURE_BYTES, self.timing.pointer)
                .await
            {
                Ok(signature) => Some(signature),
                Err(Failure::NotFound) if !signature_required => None,
                Err(failure) => {
                    unreachable = format!("{signature_url}: {failure}");
                    continue;
                }
            };
            match verify(&body, signature.as_deref()) {
                Verdict::Valid(value) => return Verdict::Valid((value, body, signature)),
                Verdict::Invalid(detail) => invalid = Some(format!("{url}: {detail}")),
                Verdict::LauncherTooOld(detail) => {
                    return Verdict::LauncherTooOld(format!("{url}: {detail}"));
                }
                Verdict::Stale(detail) => return Verdict::Stale(detail),
                Verdict::Unreachable(detail) => return Verdict::Unreachable(detail),
            }
        }
        match invalid {
            Some(detail) => Verdict::Invalid(detail),
            None => Verdict::Unreachable(unreachable),
        }
    }
}
