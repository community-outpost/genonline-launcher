//! `resources/licenses/rust-crates.txt` lists every Rust package built into the launcher, with its
//! license and copyright notices shown under Options › About › Licenses. `examples/third_party_notices.rs`
//! generates it, and this test fails while the file is out of date.

#[path = "../../examples/third_party_notices.rs"]
mod generator;

use std::{fs, path::Path};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn committed() -> String {
    fs::read_to_string(Path::new(ROOT).join(generator::OUTPUT))
        .unwrap_or_default()
        .replace("\r\n", "\n")
}

#[test]
fn the_notices_file_matches_the_dependencies() {
    let expected = generator::generate(Path::new(ROOT));
    assert!(
        committed() == expected,
        "{} is out of date; run `cargo run --example third_party_notices`",
        generator::OUTPUT
    );
}

#[test]
fn the_notices_cover_shipped_code_only() {
    let text = committed();
    let listed = |name: &str| {
        text.lines()
            .any(|line| line.starts_with(&format!("  {name} ")))
    };
    // Built into the executable.
    for name in [
        "slint",
        "reqwest",
        "rustls",
        "serde_json",
        "windows-sys",
        "zip",
    ] {
        assert!(listed(name), "{name} is built into the launcher");
    }
    // Compile-time only: proc-macros, what they use, build and dev dependencies.
    for name in [
        "serde_derive",
        "syn",
        "i-slint-compiler",
        "slint-build",
        "i-slint-backend-testing",
        "minisign",
    ] {
        assert!(!listed(name), "{name} is not part of the executable");
    }
}

#[test]
fn a_package_without_license_files_gets_the_standard_text() {
    let text = committed();
    // clipboard-win ships no license file, and its license field is BSL-1.0.
    assert!(
        text.contains("clipboard-win ships no license file. Its license is BSL-1.0"),
        "the standard text is named for clipboard-win"
    );
    assert!(text.contains("Boost Software License - Version 1.0"));
    // The MIT template gets the package's authors instead of its placeholder.
    assert!(text.contains("taffy ships no license file. Its license is MIT"));
    assert!(text.contains("Copyright (c) the taffy authors ("));
}
