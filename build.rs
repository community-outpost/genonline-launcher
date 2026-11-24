/// The gettext domain: Slint looks for `i18n/<code>/LC_MESSAGES/<CARGO_PKG_NAME>.po`.
const DOMAIN: &str = "generals-online-prototype";
/// The translated languages (English is the source language and has no catalog).
const LANGUAGES: [&str; 3] = ["de", "ru", "ar"];
/// DLLs the Windows 7 build delay-loads (see src/win7_compat.rs).
const WIN7_DELAY_LOADED: [&str; 3] = [
    "combase.dll",
    "api-ms-win-core-winrt-error-l1-1-0.dll",
    "user32.dll",
];

fn main() {
    // `@tr` texts of the UI are bundled from the same catalogs the Rust side compiles below.
    // Message ids carry no component-name context, so Rust and Slint share them.
    let config = slint_build::CompilerConfiguration::new()
        .with_bundled_translations("i18n")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None)
        // The element ids and accessible labels that `tests/options_controls.rs` finds controls by
        // (`ElementHandle`) need the debug info; the release build stays without it.
        .with_debug_info(std::env::var("PROFILE").is_ok_and(|profile| profile != "release"));
    slint_build::compile_with_config("ui/app.slint", config).expect("compile launcher UI");
    generate_catalog();
    // `Cargo.toml` is the single source of the launcher version: the self-update compares
    // `CARGO_PKG_VERSION` with the release manifest, cargo-packager stamps the same value on the
    // installer, and the PE version resource of `genonline_launcher.exe` is generated from it below.
    println!("cargo:rerun-if-changed=Cargo.toml");
    // The target, not the host, decides: release.sh cross-builds the Windows launcher on Linux.
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        embed_windows_resources();
        build_legacy_player();
    }
    println!("cargo::rustc-check-cfg=cfg(legacy_player)");
    // Windows treats a 32-bit executable without a manifest whose name contains "patch", "setup",
    // "update" or "install" as an installer and demands elevation (error 740 for patch_pack and
    // selfupdate_security). Tests and examples get an asInvoker manifest; genonline_launcher.exe has
    // its own (resources/app.manifest).
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        for kind in ["tests", "examples"] {
            println!("cargo:rustc-link-arg-{kind}=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg-{kind}=/MANIFESTUAC:level='asInvoker'");
        }
        // The exe's own imports come from System32 only (Windows 10 1607 and later), never from
        // the folder it runs from: the elevated helper copy runs from a user-writable staging
        // folder (src/dll_search.rs). 0x800 = LOAD_LIBRARY_SEARCH_SYSTEM32.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    // The Windows 7 build delay-loads the DLLs whose functions Windows 7 lacks; src/win7_compat.rs
    // supplies replacements when they are missing (the shipped executable only).
    if std::env::var("CARGO_CFG_TARGET_VENDOR").is_ok_and(|vendor| vendor == "win7") {
        for dll in WIN7_DELAY_LOADED {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}

/// The Detours sources of `third_party/detours` (its `src/Makefile` object list).
const DETOURS_SOURCES: [&str; 10] = [
    "detours.cpp",
    "modules.cpp",
    "disasm.cpp",
    "image.cpp",
    "creatwth.cpp",
    "disolx86.cpp",
    "disolx64.cpp",
    "disolia64.cpp",
    "disolarm.cpp",
    "disolarm64.cpp",
];

/// Builds the 32-bit legacy player (`legacy_player/`, docs/REPLAYS.md) with Detours into
/// `OUT_DIR`: `legacy_hook.dll`, `legacy_player.exe` and the test stand-in `legacy_probe.exe`.
/// The launcher embeds the first two and is built with `cfg(legacy_player)`. The 32-bit MSVC
/// tools are needed, so a host without them (the Linux cross-build) builds a launcher that says
/// it cannot play legacy replays.
fn build_legacy_player() {
    use std::{env, path::PathBuf, process::Command};

    const TARGET: &str = "i686-pc-windows-msvc";
    println!("cargo:rerun-if-changed=legacy_player");
    println!("cargo:rerun-if-changed=third_party/detours/src");
    let host = env::var("HOST").expect("HOST");
    if !host.ends_with("windows-msvc") {
        println!("cargo:warning=The legacy player needs the MSVC tools and is left out on {host}");
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let detours_dir = PathBuf::from("third_party/detours/src");
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .target(TARGET)
        .host(&host)
        .opt_level(2)
        .debug(false)
        .static_crt(true)
        .cargo_metadata(false)
        .warnings(false)
        .define("WIN32_LEAN_AND_MEAN", None)
        .define("_WIN32_WINNT", "0x0601")
        .define("DETOUR_DEBUG", "0")
        .include(&detours_dir)
        .out_dir(out.join("detours"));
    for source in DETOURS_SOURCES {
        build.file(detours_dir.join(source));
    }
    build.compile("detours");
    let detours = out.join("detours").join("detours.lib");
    let link = |name: &str, source: &str, compile: &[&str], linker: &[String]| {
        let objects = out.join(format!("{name}-obj"));
        std::fs::create_dir_all(&objects).expect("create the object folder");
        let mut command: Command = build.get_compiler().to_command();
        command
            .args(["/EHsc", "/DUNICODE", "/D_UNICODE"])
            .arg(format!("/Fo{}\\", objects.display()))
            .arg(format!("/Fe{}", out.join(name).display()))
            .arg(format!("legacy_player/{source}"))
            .args(compile)
            .arg("/link")
            .arg(&detours)
            .args(["shell32.lib", "ole32.lib", "user32.lib"])
            .args(linker);
        let status = command.status().expect("start the MSVC compiler");
        assert!(status.success(), "building {name} failed");
    };
    // The hook exports DetourFinishHelperProcess as ordinal 1, which the Detours import needs.
    let def = format!("/DEF:{}", PathBuf::from("legacy_player/hook.def").display());
    link("legacy_hook.dll", "hook.cpp", &["/LD"], &[def]);
    link(
        "legacy_player.exe",
        "player.cpp",
        &[],
        &["/SUBSYSTEM:WINDOWS".to_owned()],
    );
    link(
        "legacy_probe.exe",
        "probe.cpp",
        &[],
        &[
            "/SUBSYSTEM:WINDOWS".to_owned(),
            "/ENTRY:wmainCRTStartup".to_owned(),
        ],
    );
    println!("cargo:rustc-cfg=legacy_player");
}

/// Generates `app.rc` (version resource, icon, application manifest) from the Cargo package
/// version and compiles it into the executable. The application manifest is
/// `resources/app.manifest` (`asInvoker`, PerMonitorV2 DPI, long paths, UTF-8 code page) with its
/// `assemblyIdentity` version replaced by the package version.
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
         VALUE \"InternalName\", \"genonline_launcher\"\n\
         VALUE \"OriginalFilename\", \"genonline_launcher.exe\"\n\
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
fn file_version(package_version: &str) -> Option<String> {
    let parts: Vec<&str> = package_version.split('.').collect();
    let valid = parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok()
        });
    valid.then(|| format!("{}.0", parts.join(".")))
}

/// Compiles `i18n/<code>/LC_MESSAGES/generals-online-prototype.po` of every translated language
/// into `$OUT_DIR/catalog.rs`: one table per language of `(key, forms)` sorted by key, where the
/// key is the message id (`context<EOT>msgid` with a context) and the forms are the translations
/// (one for a plain message, one per plural form otherwise). Untranslated, fuzzy and obsolete
/// entries are left out, so the Rust side falls back to English like Slint does.
fn generate_catalog() {
    use std::{env, fmt::Write as _, fs, path::Path};

    let out = env::var("OUT_DIR").expect("OUT_DIR");
    let mut source = String::new();
    for code in LANGUAGES {
        let path = format!("i18n/{code}/LC_MESSAGES/{DOMAIN}.po");
        println!("cargo:rerun-if-changed={path}");
        let catalog = rspolib::pofile(Path::new(&path))
            .unwrap_or_else(|e| panic!("cannot parse {path}: {e}"));
        let mut rows: Vec<(String, Vec<String>)> = Vec::new();
        for entry in &catalog.entries {
            if entry.obsolete || entry.fuzzy() {
                continue;
            }
            let forms: Vec<String> = if entry.msgid_plural.is_some() {
                entry.msgstr_plural.clone()
            } else {
                entry.msgstr.iter().cloned().collect()
            };
            if forms.is_empty() || forms.iter().any(String::is_empty) {
                continue;
            }
            let key = match &entry.msgctxt {
                Some(context) => format!("{context}\u{4}{}", entry.msgid),
                None => entry.msgid.clone(),
            };
            rows.push((key, forms));
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows.dedup_by(|a, b| a.0 == b.0);
        writeln!(
            source,
            "static {}: &[(&str, &[&str])] = &[",
            code.to_uppercase()
        )
        .unwrap();
        for (key, forms) in &rows {
            let forms: Vec<String> = forms.iter().map(|f| format!("{f:?}")).collect();
            writeln!(source, "    ({key:?}, &[{}]),", forms.join(", ")).unwrap();
        }
        source.push_str("];\n");
    }
    fs::write(Path::new(&out).join("catalog.rs"), source).expect("write catalog.rs");
}
