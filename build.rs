fn main() {
    slint_build::compile("ui/app.slint").expect("compile launcher UI");
    #[cfg(windows)]
    {
        // Application manifest: asInvoker, PerMonitorV2 DPI, long paths, UTF-8 code page.
        println!("cargo:rerun-if-changed=resources/app.rc");
        println!("cargo:rerun-if-changed=resources/app.manifest");
        embed_resource::compile("resources/app.rc", embed_resource::NONE)
            .manifest_required()
            .expect("embed the application manifest");
    }
}
