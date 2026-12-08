//! Writes `resources/licenses/rust-crates.txt`, the license and copyright notices of every Rust
//! package built into the launcher, shown in Options › About › Licenses.
//!
//! ```text
//! cargo run --example third_party_notices
//! ```
//!
//! Run it after changing dependencies, because `tests/slow/third_party_notices.rs` fails while the
//! file is out of date. The packages are the normal (not build or dev) dependencies of the launcher
//! for its two release targets, without proc-macro crates, which run in the compiler and are not
//! part of the executable. Each package's license files are copied as they are, and packages that
//! share a text are listed together under it. A package without license files gets the standard
//! text of each license its `license` field names (`resources/licenses/spdx/`). An unknown license
//! stops the run, so a new dependency is never listed without its terms.

use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The generated file, relative to the repository root.
pub const OUTPUT: &str = "resources/licenses/rust-crates.txt";

/// The targets the launcher is built for (installer/README.md): 32-bit Windows only, the
/// development build and the release.
const TARGETS: [&str; 2] = ["i686-pc-windows-msvc", "i686-win7-windows-msvc"];

/// File name prefixes (upper case) of license and notice files in a package's root folder, and every
/// file of a `LICENSES/` folder counts too.
const LICENSE_FILES: [&str; 6] = [
    "LICENSE",
    "LICENCE",
    "COPYING",
    "NOTICE",
    "UNLICENSE",
    "COPYRIGHT",
];

/// The standard texts used for a package without license files.
const STANDARD_TEXTS: [&str; 3] = ["MIT", "Apache-2.0", "BSL-1.0"];

struct Package {
    name: String,
    version: String,
    license: String,
    /// The license texts, or the standard ones for a package without files.
    texts: Vec<String>,
}

/// The notices file for the launcher whose `Cargo.toml` is in `root`.
pub fn generate(root: &Path) -> String {
    // (name, version) -> the package's metadata (folder, license field, authors).
    let metadata = cargo(root, &["metadata", "--format-version", "1"]);
    let metadata: Value = serde_json::from_str(&metadata).expect("cargo metadata output");
    let packages: BTreeMap<(String, String), &Value> = metadata["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .map(|package| {
            let name = package["name"].as_str().expect("name").to_owned();
            let version = package["version"].as_str().expect("version").to_owned();
            ((name, version), package)
        })
        .collect();
    let root_name = metadata["resolve"]["root"]
        .as_str()
        .and_then(|id| {
            packages
                .values()
                .find(|package| package["id"].as_str() == Some(id))
        })
        .and_then(|package| package["name"].as_str())
        .expect("root package")
        .to_owned();

    let mut included: BTreeSet<(String, String)> = BTreeSet::new();
    for target in TARGETS {
        included.extend(
            built_packages(root, target)
                .into_iter()
                .filter(|(name, _)| *name != root_name),
        );
    }

    let mut list: Vec<Package> = included
        .iter()
        .map(|key| {
            let package = packages
                .get(key)
                .unwrap_or_else(|| panic!("{} {} is not in cargo metadata", key.0, key.1));
            read_package(root, package)
        })
        .collect();
    list.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));

    // Each distinct text appears once, with the packages that use it, ordered by its first package.
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for package in &list {
        let label = format!("{} {}", package.name, package.version);
        for text in &package.texts {
            match groups.iter_mut().find(|(known, _)| known == text) {
                Some((_, users)) => users.push(label.clone()),
                None => groups.push((text.clone(), vec![label.clone()])),
            }
        }
    }

    let rule = "=".repeat(80);
    let mut out = String::new();
    out.push_str("Open-source packages in the Generals Online launcher\n\n");
    out.push_str(
        "The launcher is built with these Rust packages. Their license and copyright notices \
         follow; packages that share the same text are listed together above it.\n\n",
    );
    out.push_str(&format!("Packages ({}):\n", list.len()));
    for package in &list {
        out.push_str(&format!(
            "  {} {} ({})\n",
            package.name, package.version, package.license
        ));
    }
    for (text, users) in &groups {
        out.push_str(&format!(
            "\n{rule}\nUsed by: {}\n{rule}\n\n",
            users.join(", ")
        ));
        out.push_str(text);
        out.push('\n');
    }
    out
}

/// The output of a `cargo` command in `root` (locked and offline, so it never changes the lock
/// file or reaches the network).
fn cargo(root: &Path, args: &[&str]) -> String {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(root)
        .args(args)
        .args(["--locked", "--offline"])
        .output()
        .expect("run cargo");
    assert!(
        output.status.success(),
        "cargo {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("cargo output is UTF-8")
}

/// (name, version) of every package compiled into the executable for `target`: `cargo tree`
/// resolves the features of a normal build, follows normal dependencies only and leaves out
/// proc-macro crates with everything they use.
fn built_packages(root: &Path, target: &str) -> BTreeSet<(String, String)> {
    let tree = cargo(
        root,
        &[
            "tree",
            "--edges",
            "normal,no-proc-macro",
            "--target",
            target,
            "--prefix",
            "none",
            "--format",
            "{p}",
        ],
    );
    tree.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let name = words.next()?;
            let version = words.next()?.strip_prefix('v')?;
            Some((name.to_owned(), version.to_owned()))
        })
        .collect()
}

fn read_package(root: &Path, package: &Value) -> Package {
    let name = package["name"].as_str().expect("name").to_owned();
    let version = package["version"].as_str().expect("version").to_owned();
    let license = package["license"].as_str().unwrap_or("").to_owned();
    let dir = Path::new(package["manifest_path"].as_str().expect("manifest path"))
        .parent()
        .expect("package folder")
        .to_owned();

    let mut files: Vec<PathBuf> = sorted_files(&dir)
        .into_iter()
        .filter(|path| {
            let upper = file_name(path).to_uppercase();
            LICENSE_FILES.iter().any(|prefix| upper.starts_with(prefix))
        })
        .collect();
    files.extend(sorted_files(&dir.join("LICENSES")));

    let texts = if files.is_empty() {
        standard_texts(root, &name, &license, package)
    } else {
        files
            .iter()
            .map(|path| normalize(&read_text(path)))
            .collect()
    };
    Package {
        name,
        version,
        license,
        texts,
    }
}

/// The standard text of every license `license` names, for a package that ships no license file.
fn standard_texts(root: &Path, name: &str, license: &str, package: &Value) -> Vec<String> {
    let ids = license_ids(license);
    assert!(
        !ids.is_empty(),
        "{name} has no license file and no license field; add its terms by hand"
    );
    let authors: Vec<&str> = package["authors"]
        .as_array()
        .map(|authors| authors.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let holders = if authors.is_empty() {
        format!("the {name} authors")
    } else {
        format!("the {name} authors ({})", authors.join(", "))
    };
    ids.iter()
        .map(|id| {
            assert!(
                STANDARD_TEXTS.contains(&id.as_str()),
                "{name} has no license file and its license {id} has no standard text in \
                 resources/licenses/spdx/; add it"
            );
            let text = read_text(
                &root
                    .join("resources/licenses/spdx")
                    .join(format!("{id}.txt")),
            );
            let text = normalize(&text).replace("<year> <copyright holders>", &holders);
            format!(
                "{name} ships no license file. Its license is {license}; the standard {id} text \
                 follows.\n\n{text}"
            )
        })
        .collect()
}

/// The license ids of an SPDX expression ("MIT OR Apache-2.0", "MIT/Apache-2.0"), without
/// operators and `WITH` exceptions.
fn license_ids(expression: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut after_with = false;
    for token in expression
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == '/')
        .filter(|token| !token.is_empty())
    {
        match token {
            "OR" | "AND" => {}
            "WITH" => after_with = true,
            _ if after_with => after_with = false,
            _ => {
                if !ids.iter().any(|id| id == token) {
                    ids.push(token.to_owned());
                }
            }
        }
    }
    ids
}

fn sorted_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort_by_key(|path| file_name(path));
    files
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn read_text(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Normalizes to LF line ends without trailing spaces or leading and trailing blank lines.
fn normalize(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim_matches('\n')
        .to_owned()
}

#[allow(dead_code)]
fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = generate(root);
    fs::write(root.join(OUTPUT), &text).expect("write the notices file");
    println!("wrote {OUTPUT} ({} KB)", text.len() / 1024);
}
