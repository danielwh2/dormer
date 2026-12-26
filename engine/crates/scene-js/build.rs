fn main() {
    #[cfg(feature = "javascriptcore")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/jsc.m");
        cc::Build::new()
            .file("src/jsc.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("scene_jsc");
        println!("cargo:rustc-link-lib=framework=JavaScriptCore");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
}
