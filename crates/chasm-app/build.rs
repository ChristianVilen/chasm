fn main() {
    println!("cargo::rustc-check-cfg=cfg(chasm_webkit)");
    chasm_build::embed_windows_icon(&["chasm-app"]);
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            let path = "src/shell/browser/WebView.m";
            println!("cargo:rerun-if-changed={path}");
            cc::Build::new()
                .file(path)
                .flag("-fobjc-arc")
                .flag("-fblocks")
                .compile("browser");
            println!("cargo:rustc-link-lib=framework=WebKit");
            println!("cargo:rustc-link-lib=framework=QuartzCore");
        }
        #[cfg(target_os = "linux")]
        Ok("linux") => linux_page_helper(),
        _ => {}
    }
}

#[cfg(target_os = "linux")]
fn pkg_config(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("pkg-config")
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Builds `browser_engine/helper.c` into its own executable, which links
/// WebKitGTK so chasm-app doesn't, and sets `CHASM_WEBKIT_HELPER` to it.
/// Without WebKitGTK 4.1's development files, version 2.42 or later, the app
/// builds without it, unless `CHASM_REQUIRE_WEBKIT=1`, as builds that are
/// installed set, makes that an error.
#[cfg(target_os = "linux")]
fn linux_page_helper() {
    use sha2::Digest;
    let source = "src/browser_engine/helper.c";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=CHASM_REQUIRE_WEBKIT");
    let packages = ["webkit2gtk-4.1 >= 2.42", "gtk+-3.0"];
    let Some(flags) = pkg_config(&[&["--cflags", "--libs"][..], &packages].concat()) else {
        let missing = "pkg-config found no webkit2gtk-4.1 2.42 or later and gtk+-3.0";
        if std::env::var_os("CHASM_REQUIRE_WEBKIT").is_some_and(|v| v == "1") {
            panic!(
                "CHASM_REQUIRE_WEBKIT=1, but {missing}; install WebKitGTK 4.1 and GTK 3's \
                 development files (libwebkit2gtk-4.1-dev and libgtk-3-dev on Ubuntu)"
            );
        }
        println!("cargo:warning=building without the Linux browser page: {missing}");
        return;
    };
    let prefix = pkg_config(&["--variable=prefix", "gtk+-3.0"]).unwrap_or_else(|| "/usr".into());
    let build_id = chasm_build::BUILD_ID;
    assert!(
        build_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".+_-".contains(c)),
        "build ID {build_id:?} doesn't fit in a C string unescaped"
    );
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let helper = out.join("chasm-webkit");
    // Debug info would name this checkout, and so give the helper, whose digest
    // the app holds, other bytes in each one.
    let compiler = cc::Build::new()
        .cargo_metadata(false)
        .debug(false)
        .get_compiler();
    let status = compiler
        .to_command()
        .args(["-std=gnu11", "-O2", "-Wall", "-Wno-deprecated-declarations"])
        .arg(format!("-DCHASM_BROADWAYD=\"{prefix}/bin/broadwayd\""))
        .arg(format!("-DCHASM_BUILD_ID=\"{build_id}\""))
        .arg(source)
        // Only the libraries it calls, whatever the linker's default.
        .arg("-Wl,--as-needed")
        .args(flags.split_whitespace())
        .arg("-lm")
        .arg("-o")
        .arg(&helper)
        .status()
        .expect("run the C compiler");
    assert!(status.success(), "compiling {source} failed");
    // Relative to the profile directory, `<profile>/build/<package>-<hash>/out`:
    // a checkout's own path in here would keep the crate's build from being
    // shared with other checkouts.
    let profile = out
        .ancestors()
        .nth(3)
        .expect("OUT_DIR is in a profile directory");
    let name = helper
        .strip_prefix(profile)
        .expect("the helper is in OUT_DIR");
    println!("cargo:rustc-env=CHASM_WEBKIT_HELPER={}", name.display());
    // Ties the installed helper to this app even where it can't run.
    let bytes = std::fs::read(&helper).expect("read the page helper");
    let digest = sha2::Sha256::digest(&bytes);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    println!("cargo:rustc-env=CHASM_WEBKIT_HELPER_SHA256={hex}");
    println!("cargo:rustc-cfg=chasm_webkit");
}
