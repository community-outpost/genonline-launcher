//! `exemeta::read` against the built launcher exe, whose version resource `build.rs` stamps from
//! the package version.

#[cfg(windows)]
#[test]
fn reads_the_version_resource_of_a_real_exe() {
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_genonline_launcher"));
    let info = generals_online_prototype::exemeta::read(exe).unwrap();
    assert_eq!(info.release(), env!("CARGO_PKG_VERSION"));
    // Only game exes carry the custom strings.
    assert!(info.channel.is_none());
}
