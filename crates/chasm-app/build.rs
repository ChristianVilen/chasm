use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(chasm_webkit)");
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
        }
        Ok("linux") => linux_page_helper(),
        _ => {}
    }
}

fn pkg_config(args: &[&str]) -> Option<String> {
    let out = Command::new("pkg-config").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Builds `browser_engine/helper.c` into its own executable, which links
/// WebKitGTK so chasm-app doesn't, and sets `CHASM_WEBKIT_HELPER` to it.
/// Without WebKitGTK 4.1's development files, version 2.40 or later, the app
/// builds without it.
fn linux_page_helper() {
    let source = "src/browser_engine/helper.c";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    let packages = ["webkit2gtk-4.1 >= 2.40", "gtk+-3.0"];
    let Some(flags) = pkg_config(&[&["--cflags", "--libs"][..], &packages].concat()) else {
        println!(
            "cargo:warning=building without the Linux browser page: \
             pkg-config found no webkit2gtk-4.1 2.40 or later and gtk+-3.0"
        );
        return;
    };
    let prefix = pkg_config(&["--variable=prefix", "gtk+-3.0"]).unwrap_or_else(|| "/usr".into());
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let helper = out.join("chasm-webkit");
    let compiler = cc::Build::new().cargo_metadata(false).get_compiler();
    let status = compiler
        .to_command()
        .args(["-std=gnu11", "-O2", "-Wall", "-Wno-deprecated-declarations"])
        .arg(format!("-DCHASM_BROADWAYD=\"{prefix}/bin/broadwayd\""))
        .arg(source)
        .args(flags.split_whitespace())
        .arg("-lm")
        .arg("-o")
        .arg(&helper)
        .status()
        .expect("run the C compiler");
    assert!(status.success(), "compiling {source} failed");
    println!("cargo:rustc-env=CHASM_WEBKIT_HELPER={}", helper.display());
    println!("cargo:rustc-cfg=chasm_webkit");
}
