//! Content patch packaging, the maintainer side of the update flow (`examples/patch_pack.rs`).
//!
//! Turns a folder of game files into the two files the CDN serves: the package zip and the
//! `manifest.json` that describes it (spec 4.1). The folder is checked and the result is proven
//! with the launcher's own code: `UpdateManifest::parse`, `extract_safely` and `plan_files`.
//! Nothing is applied and nothing outside the output folder and a temporary folder is touched.

use super::{Cancel, UpdateManifest, extract, plan, sanitize_path_segment};
use crate::{config::UpdaterSettings, fsutil};
use std::{
    fmt::Display,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use url::Url;

/// What to pack. `url_base` defaults to the first configured content base.
pub struct PackRequest {
    pub input: PathBuf,
    pub version: String,
    pub url_base: Option<String>,
    pub notes: Option<String>,
    /// The package file name; defaults to `GeneralsOnline_portable_<version>.zip`, whose version
    /// part is what the launcher reads as the release identity (`download_url_pattern`).
    pub name: Option<String>,
    pub out: PathBuf,
}

/// The result of a successful, self-checked run.
#[derive(Debug)]
pub struct PackReport {
    pub zip: PathBuf,
    pub manifest: PathBuf,
    pub files: usize,
    pub size: u64,
    pub sha256: String,
    /// The identity the launcher derives from the manifest and writes to the version marker.
    pub identity: String,
    /// Things that are legal but probably not intended.
    pub warnings: Vec<String>,
}

impl PackReport {
    /// The text both front ends print: warnings, then the facts to publish.
    pub fn summary(&self) -> String {
        let mut lines: Vec<String> = (self.warnings.iter())
            .map(|w| format!("warning: {w}"))
            .collect();
        lines.extend([
            format!("files:    {}", self.files),
            format!("package:  {}", self.zip.display()),
            format!("size:     {} bytes", self.size),
            format!("sha256:   {}", self.sha256),
            format!("release:  {}", self.identity),
            format!("manifest: {}", self.manifest.display()),
            "self-check passed: the launcher accepts the manifest and the zip".to_owned(),
        ]);
        lines.join(
            "
",
        )
    }
}

/// A temporary folder that is removed again, whatever happens.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("go-patch-pack-{}", fsutil::unique_token()));
        fs::create_dir_all(&path).map_err(|e| path_error(&path, e))?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn path_error(path: &Path, error: impl Display) -> String {
    format!("{}: {error}", path.display())
}

/// The same entry-name rule the launcher applies when it extracts a package.
pub fn validate_entry_name(name: &str) -> Result<(), String> {
    extract::checked_name(name)
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Trimmed, at most 100 characters, no control characters (the rule for the version marker).
fn checked_version(version: &str) -> Result<String, String> {
    let version = version.trim();
    if version.is_empty() || version.chars().count() > 100 || version.chars().any(char::is_control)
    {
        return Err("--version must be 1 to 100 characters without control characters".into());
    }
    Ok(version.to_owned())
}

/// The package name must be a plain `.zip` file name.
fn checked_name(name: &str) -> Result<(), String> {
    let plain = fsutil::file_name_of(name) == name && sanitize_path_segment(name) == name;
    if !plain || !name.to_ascii_lowercase().ends_with(".zip") {
        return Err(format!(
            "--name must be a plain .zip file name, not {name:?}"
        ));
    }
    Ok(())
}

/// `<base>/<name>`, https only (the launcher refuses anything else).
fn download_url(base: &str, name: &str) -> Result<String, String> {
    let base = if base.ends_with('/') {
        base.to_owned()
    } else {
        format!("{base}/")
    };
    let base = Url::parse(&base).map_err(|e| format!("--url-base is not a URL: {e}"))?;
    if base.scheme() != "https" {
        return Err("--url-base must use https".into());
    }
    let url = base
        .join(name)
        .map_err(|e| format!("bad package name: {e}"))?;
    Ok(url.into())
}

/// Every file below `input` as `(entry name, path)`, sorted. Links are refused, entry names are
/// checked with the launcher's rule and names that differ only by case are refused.
fn collect(input: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    if !input.is_dir() {
        return Err(format!("{} is not a folder", input.display()));
    }
    let files = plan::payload_files(input).map_err(|e| e.to_string())?;
    if files.is_empty() {
        return Err(format!("{} contains no files", input.display()));
    }
    for (name, _) in &files {
        validate_entry_name(name)?;
    }
    for pair in files.windows(2) {
        if pair[0].0.eq_ignore_ascii_case(&pair[1].0) {
            return Err(format!(
                "duplicate entry (case): {} / {}",
                pair[0].0, pair[1].0
            ));
        }
    }
    Ok(files)
}

/// Deterministic zip: entries in the sorted order of `files`, deflated, fixed timestamp.
fn write_zip(files: &[(String, PathBuf)], zip_path: &Path) -> Result<(), String> {
    let file = fs::File::create(zip_path).map_err(|e| path_error(zip_path, e))?;
    let mut writer = zip::ZipWriter::new(io::BufWriter::new(file));
    for (name, path) in files {
        let length = fs::metadata(path).map_err(|e| path_error(path, e))?.len();
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .last_modified_time(zip::DateTime::default())
            .large_file(length >= u64::from(u32::MAX));
        writer
            .start_file(name.as_str(), options)
            .map_err(|e| path_error(path, e))?;
        let mut source = fs::File::open(path).map_err(|e| path_error(path, e))?;
        io::copy(&mut source, &mut writer).map_err(|e| path_error(path, e))?;
    }
    let mut inner = writer.finish().map_err(|e| path_error(zip_path, e))?;
    inner.flush().map_err(|e| path_error(zip_path, e))
}

/// The manifest the CDN serves: the live field order, `release_notes` null when absent.
fn manifest_json(request: &PackRequest, version: &str, url: &str, size: u64, sha: &str) -> String {
    let notes = (request.notes.as_deref().map(str::trim)).filter(|n| !n.is_empty());
    let value = serde_json::json!({
        "version": version,
        "download_url": url,
        "size": size,
        "release_notes": notes,
        "sha256": sha,
    });
    format!("{value:#}\n")
}

/// Proves the launcher would accept the result: the manifest parses and describes the zip, the
/// zip extracts safely and every non-ignored file gets a destination. Returns the manifest.
fn self_check(
    zip: &Path,
    manifest_bytes: &[u8],
    expected: (&str, &str, usize),
    settings: &UpdaterSettings,
) -> Result<UpdateManifest, String> {
    let (version, name, file_count) = expected;
    let manifest = UpdateManifest::parse(manifest_bytes).map_err(|e| e.to_string())?;
    let size = fs::metadata(zip).map_err(|e| e.to_string())?.len();
    let sha = fsutil::sha256_file_hex_upper(zip).map_err(|e| e.to_string())?;
    if manifest.version != version || manifest.file_name != name {
        return Err("self-check: the manifest does not name this package".into());
    }
    if manifest.size != size || manifest.sha256 != sha {
        return Err("self-check: the manifest size or hash does not match the zip".into());
    }
    let temp = TempDir::new()?;
    let payload = temp.0.join("payload");
    let extracted = extract::extract_safely(zip, &payload, &Cancel::new())
        .map_err(|e| format!("self-check: extraction failed: {e}"))?;
    if extracted != file_count {
        return Err(format!(
            "self-check: {extracted} files extracted, {file_count} expected"
        ));
    }
    let (game, documents) = (temp.0.join("game"), temp.0.join("documents"));
    for dir in [&game, &documents] {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    plan::plan_files(&payload, &game, &documents, settings, true)
        .map_err(|e| format!("self-check: planning failed: {e}"))?;
    Ok(manifest)
}

/// Validates the folder, writes `<out>/<name>` and `<out>/manifest.json`, then self-checks them.
pub fn pack(request: &PackRequest, settings: &UpdaterSettings) -> Result<PackReport, String> {
    let version = checked_version(&request.version)?;
    let name = request.name.clone().unwrap_or_else(|| {
        format!(
            "GeneralsOnline_portable_{}.zip",
            sanitize_path_segment(&version)
        )
    });
    checked_name(&name)?;
    let base = match &request.url_base {
        Some(base) => base.clone(),
        None => settings
            .content_base_uris()
            .first()
            .map(Url::to_string)
            .ok_or("no content base URL is configured; pass --url-base")?,
    };
    let url = download_url(&base, &name)?;

    let input = request
        .input
        .canonicalize()
        .map_err(|e| path_error(&request.input, e))?;
    let files = collect(&input)?;
    fs::create_dir_all(&request.out).map_err(|e| path_error(&request.out, e))?;
    let out = request
        .out
        .canonicalize()
        .map_err(|e| path_error(&request.out, e))?;
    if out.starts_with(&input) {
        return Err("--out must not be inside the input folder".into());
    }

    let mut warnings = Vec::new();
    for (entry, _) in &files {
        if (settings.ignore_archive_paths.iter()).any(|p| plan::archive_path_matches(entry, p)) {
            warnings.push(format!(
                "{entry}: the launcher ignores this path when installing"
            ));
        }
    }
    let notes = (request.notes.as_deref().map(str::trim)).filter(|n| !n.is_empty());
    if notes.is_some_and(|n| !Url::parse(n).is_ok_and(|u| u.scheme() == "https")) {
        warnings.push("the launcher only shows release_notes when it is an https URL".into());
    }

    let zip = request.out.join(&name);
    write_zip(&files, &zip)?;
    let size = fs::metadata(&zip).map_err(|e| e.to_string())?.len();
    let sha256 = fsutil::sha256_file_hex_upper(&zip).map_err(|e| e.to_string())?;
    let json = manifest_json(request, &version, &url, size, &sha256);
    let manifest_path = request.out.join("manifest.json");
    fs::write(&manifest_path, &json).map_err(|e| path_error(&manifest_path, e))?;

    let expected = (version.as_str(), name.as_str(), files.len());
    let manifest = self_check(&zip, json.as_bytes(), expected, settings)?;
    let identity = manifest.release_identity(settings);
    if !identity.eq_ignore_ascii_case(&version) {
        warnings.push(format!(
            "the launcher will record release {identity:?}, not the version {version:?} \
             (the identity comes from the package name)"
        ));
    }
    Ok(PackReport {
        zip,
        manifest: manifest_path,
        files: files.len(),
        size,
        sha256,
        identity,
        warnings,
    })
}
