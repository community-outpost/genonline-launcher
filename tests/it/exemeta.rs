//! The built launcher exe carries a version resource that `build.rs` stamps from the package
//! version. A macOS program carries an Info.plist in its `__TEXT,__info_plist` section, the way
//! the client's build puts it there.

#[cfg(target_os = "macos")]
const CLIENT_INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleShortVersionString</key>
    <string>2026.12.0</string>
    <key>ProductVersion</key>
    <string>2026.12.0-dev+abc1234</string>
    <key>GenOnlineChannel</key>
    <string>dev</string>
    <key>GenOnlineBaselineDataPack</key>
    <string>genonline_zerohour@2026.12.0.gpk</string>
    <key>GitReleaseTag</key>
    <string>v2026.12.0-14-gabc1234</string>
    <key>GitCommit</key>
    <string>abc1234</string>
</dict>
</plist>
"#;

/// Links an empty program at `dir/name`, with `plist` in its Info.plist section when given.
#[cfg(target_os = "macos")]
fn link_program(dir: &std::path::Path, name: &str, plist: Option<&str>) -> std::path::PathBuf {
    let source = dir.join("main.c");
    std::fs::write(&source, "int main(void) { return 0; }\n").unwrap();
    let program = dir.join(name);
    let mut cc = std::process::Command::new("cc");
    cc.arg(&source).arg("-o").arg(&program);
    if let Some(plist) = plist {
        let plist_path = dir.join(format!("{name}.plist"));
        std::fs::write(&plist_path, plist).unwrap();
        cc.arg(format!(
            "-Wl,-sectcreate,__TEXT,__info_plist,{}",
            plist_path.display()
        ));
    }
    assert!(cc.status().unwrap().success(), "cc could not link {name}");
    program
}

#[cfg(target_os = "macos")]
#[test]
fn reads_the_info_plist_section_of_a_real_program() {
    let dir = tempfile::tempdir().unwrap();
    let program = link_program(dir.path(), "genonline_zerohour", Some(CLIENT_INFO_PLIST));
    let info = genonline_launcher::platform::exemeta::read(&program).unwrap();
    assert_eq!(info.release(), "2026.12.0");
    assert_eq!(
        info.product_version.as_deref(),
        Some("2026.12.0-dev+abc1234")
    );
    assert_eq!(info.channel.as_deref(), Some("dev"));
    assert_eq!(
        info.baseline_data_pack.as_deref(),
        Some("genonline_zerohour@2026.12.0.gpk")
    );
    assert_eq!(
        info.git_release_tag.as_deref(),
        Some("v2026.12.0-14-gabc1234")
    );
    assert_eq!(info.git_commit.as_deref(), Some("abc1234"));
}

#[cfg(target_os = "macos")]
#[test]
fn a_program_without_an_info_plist_has_no_build_identity() {
    let dir = tempfile::tempdir().unwrap();
    let program = link_program(dir.path(), "plain", None);
    let error = genonline_launcher::platform::exemeta::read(&program).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}

#[cfg(windows)]
#[test]
fn reads_the_version_resource_of_a_real_exe() {
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_genonline_launcher"));
    let info = genonline_launcher::platform::exemeta::read(exe).unwrap();
    assert_eq!(info.release(), env!("CARGO_PKG_VERSION"));
    // Only game exes carry the custom strings.
    assert!(info.channel.is_none());
}
