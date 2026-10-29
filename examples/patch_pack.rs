//! Packs a folder of game files into a content patch: the zip and the `manifest.json` the
//! launcher's updater consumes (see `docs/PATCH_PACKAGING.md`). Maintainer tool, not shipped.
//!
//! ```text
//! cargo run --example patch_pack -- <input folder> --version <ver> [--url-base <https://cdn/>]
//!     [--notes <file|text>] [--name <zip file name>] [--required] --out <output dir>
//! ```

use generals_online_prototype::{
    config::UpdaterSettings,
    updater::pack::{PackRequest, pack},
};
use std::{env, fs, path::PathBuf, process::ExitCode};

const USAGE: &str = "usage: patch_pack <input folder> --version <ver> [--url-base <https://cdn/>] \
[--notes <file|text>] [--name <zip file name>] [--required] --out <output dir>";

fn parse(args: Vec<String>) -> Result<PackRequest, String> {
    let (mut input, mut version, mut url_base) = (None, None, None);
    let (mut notes, mut name, mut out) = (None, None, None);
    let mut required = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let slot = match arg.as_str() {
            "--version" => &mut version,
            "--url-base" => &mut url_base,
            "--notes" => &mut notes,
            "--name" => &mut name,
            "--out" => &mut out,
            "--required" => {
                required = true;
                continue;
            }
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            _ if input.is_none() => {
                input = Some(arg);
                continue;
            }
            _ => return Err(format!("unexpected argument {arg}")),
        };
        *slot = Some(args.next().ok_or(format!("{arg} needs a value"))?);
    }
    // `--notes` is a file when one exists at that path, else the text itself.
    let notes = match notes {
        Some(value) if fs::metadata(&value).is_ok_and(|m| m.is_file()) => {
            Some(fs::read_to_string(&value).map_err(|e| format!("{value}: {e}"))?)
        }
        other => other,
    };
    Ok(PackRequest {
        input: input.ok_or("missing <input folder>")?.into(),
        version: version.ok_or("missing --version")?,
        url_base,
        notes,
        name,
        out: PathBuf::from(out.ok_or("missing --out")?),
        required,
    })
}

fn main() -> ExitCode {
    let request = match parse(env::args().skip(1).collect()) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("error: {message}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let settings = match UpdaterSettings::load_validated() {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("error: updater settings: {error}");
            return ExitCode::FAILURE;
        }
    };
    match pack(&request, &settings) {
        Ok(report) => {
            for warning in &report.warnings {
                println!("warning: {warning}");
            }
            println!("files:    {}", report.files);
            println!("package:  {}", report.zip.display());
            println!("size:     {} bytes", report.size);
            println!("sha256:   {}", report.sha256);
            println!("release:  {}", report.identity);
            println!("manifest: {}", report.manifest.display());
            println!("self-check passed: the launcher accepts the manifest and the zip");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}
