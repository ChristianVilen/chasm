fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let path = "src/shell/browser/WebView.m";
        println!("cargo:rerun-if-changed={path}");
        cc::Build::new()
            .file(path)
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("browser");
        println!("cargo:rustc-link-lib=framework=WebKit");
    }
}
