fn main() {
    slint_build::compile("ui/app.slint").expect("compile launcher UI");
    // `Cargo.toml` is the single source of the launcher version: the self-update compares
    // `CARGO_PKG_VERSION` with the release manifest, cargo-packager stamps the same value on the
    // installer, and the PE version resource of `GenOnlineLauncher.exe` is generated from it below.
    println!("cargo:rerun-if-changed=Cargo.toml");
    #[cfg(windows)]
    embed_windows_resources();
}

/// Generates `app.rc` (version resource, icon, application manifest) from the Cargo package
/// version and compiles it into the executable. The application manifest is
/// `resources/app.manifest` (`asInvoker`, PerMonitorV2 DPI, long paths, UTF-8 code page) with its
/// `assemblyIdentity` version replaced by the package version.
#[cfg(windows)]
fn embed_windows_resources() {
    use std::{env, fs, path::Path};

    println!("cargo:rerun-if-changed=resources/app.manifest");
    println!("cargo:rerun-if-changed=installer/generals-online.ico");
    let out = env::var("OUT_DIR").expect("OUT_DIR");
    let root = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let version = file_version(&env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION"))
        .expect("the package version must be major.minor.patch (each at most 65535)");

    let manifest = fs::read_to_string("resources/app.manifest").expect("read app.manifest");
    let manifest = manifest.replacen("version=\"1.0.13.0\"", &format!("version=\"{version}\""), 1);
    assert!(
        manifest.contains(&format!("version=\"{version}\"")),
        "resources/app.manifest must carry the placeholder assemblyIdentity version 1.0.13.0"
    );
    let manifest_path = Path::new(&out).join("app.manifest");
    fs::write(&manifest_path, manifest).expect("write app.manifest");

    let commas = version.replace('.', ",");
    let quote = |path: &Path| path.display().to_string().replace('\\', "/");
    let icon = quote(&Path::new(&root).join("installer/generals-online.ico"));
    let script = format!(
        "#define CREATEPROCESS_MANIFEST_RESOURCE_ID 1\n\
         #define RT_MANIFEST 24\n\
         CREATEPROCESS_MANIFEST_RESOURCE_ID RT_MANIFEST \"{manifest}\"\n\
         1 ICON \"{icon}\"\n\
         1 VERSIONINFO\n\
         FILEVERSION {commas}\n\
         PRODUCTVERSION {commas}\n\
         FILEOS 0x00000004L\n\
         FILETYPE 0x00000001L\n\
         BEGIN\n\
         BLOCK \"StringFileInfo\"\n\
         BEGIN\n\
         BLOCK \"040904B0\"\n\
         BEGIN\n\
         VALUE \"CompanyName\", \"Generals Online community\"\n\
         VALUE \"FileDescription\", \"Generals Online Launcher\"\n\
         VALUE \"FileVersion\", \"{version}\"\n\
         VALUE \"InternalName\", \"GenOnlineLauncher\"\n\
         VALUE \"OriginalFilename\", \"GenOnlineLauncher.exe\"\n\
         VALUE \"ProductName\", \"Generals Online\"\n\
         VALUE \"ProductVersion\", \"{version}\"\n\
         END\n\
         END\n\
         BLOCK \"VarFileInfo\"\n\
         BEGIN\n\
         VALUE \"Translation\", 0x0409, 1200\n\
         END\n\
         END\n",
        manifest = quote(&manifest_path),
    );
    let script_path = Path::new(&out).join("app.rc");
    fs::write(&script_path, script).expect("write app.rc");
    embed_resource::compile(&script_path, embed_resource::NONE)
        .manifest_required()
        .expect("embed the application manifest and version resources");
}

/// `1.0.13` -> `1.0.13.0` (three numeric parts, each a valid PE version component).
#[cfg(windows)]
fn file_version(package_version: &str) -> Option<String> {
    let parts: Vec<&str> = package_version.split('.').collect();
    let valid = parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok()
        });
    valid.then(|| format!("{}.0", parts.join(".")))
}
