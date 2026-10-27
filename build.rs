fn main() {
    slint_build::compile("ui/app.slint").expect("compile launcher UI");
    // `resources/app.rc` is the single source of the launcher version: the self-update compares
    // the PE FileVersion stamped there with the release manifest (`selfupdate::running_version`).
    println!("cargo:rerun-if-changed=resources/app.rc");
    let script = std::fs::read_to_string("resources/app.rc").expect("read resources/app.rc");
    let version = file_version(&script).expect("FILEVERSION a,b,c,d in resources/app.rc");
    println!("cargo:rustc-env=GO_LAUNCHER_VERSION={version}");
    #[cfg(windows)]
    {
        // Application manifest: asInvoker, PerMonitorV2 DPI, long paths, UTF-8 code page.
        println!("cargo:rerun-if-changed=resources/app.manifest");
        println!("cargo:rerun-if-changed=installer/generals-online.ico");
        embed_resource::compile("resources/app.rc", embed_resource::NONE)
            .manifest_required()
            .expect("embed the application manifest");
    }
}

/// `FILEVERSION 1,0,13,0` -> `1.0.13.0`.
fn file_version(script: &str) -> Option<String> {
    let line = script
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("FILEVERSION "))?;
    let parts: Vec<&str> = line["FILEVERSION ".len()..]
        .split(',')
        .map(str::trim)
        .collect();
    let valid = parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    valid.then(|| parts.join("."))
}
