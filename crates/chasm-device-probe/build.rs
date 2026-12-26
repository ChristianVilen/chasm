//! Compiles the libraries in `src/library` for the iOS simulator and embeds
//! them in the crate, so that they always match the host code beside them
//! and need no place in the app bundle.
//!
//! That takes a Mac with an Xcode that accepts them. Elsewhere, and with the
//! Command Line Tools alone, the crate builds without them and says so at run
//! time. A release build for macOS on a Mac fails instead.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PROBE: &str = "src/library/probe.m";
const SWIFTUI: &str = "src/library/swiftui.swift";

fn main() {
    println!("cargo:rerun-if-changed=src/library");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=CHASM_RELEASE");
    println!("cargo:rustc-check-cfg=cfg(has_probe)");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") || !cfg!(target_os = "macos") {
        return;
    }
    println!("cargo:rustc-env=CHASM_PROBE_BUILD={}", fingerprint());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    match compile(&out) {
        Ok(()) => println!("cargo:rustc-cfg=has_probe"),
        Err(why) if env::var("CHASM_RELEASE").as_deref() == Ok("1") => {
            panic!("a release needs the iOS simulator probe: {why}")
        }
        Err(why) => println!(
            "cargo:warning=built without the iOS simulator probe, so what is on a device's \
             screen can't be traced to UIKit and SwiftUI code: {why}"
        ),
    }
}

fn compile(out: &Path) -> Result<(), String> {
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => return Err(format!("no simulator runs on {other:?}")),
    };
    let sdk = xcrun(["--show-sdk-path"])?;
    let sdk = sdk.trim();
    let probe = out.join("libChasmProbe.dylib");
    let args = [
        "clang",
        "-arch",
        arch,
        "-mios-simulator-version-min=17.0",
        "-isysroot",
        sdk,
        "-fobjc-arc",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Wno-unused-parameter",
        "-Werror",
        "-dynamiclib",
        "-framework",
        "UIKit",
        "-framework",
        "QuartzCore",
        "-framework",
        "CoreGraphics",
        "-framework",
        "Foundation",
        "-install_name",
        "@rpath/libChasmProbe.dylib",
        PROBE,
        "-o",
    ];
    xcrun(args.iter().map(OsStr::new).chain([probe.as_os_str()]))?;
    let target = format!("{arch}-apple-ios17.0-simulator");
    let swiftui = out.join("libChasmProbeSwiftUI.dylib");
    let args = [
        "swiftc",
        "-swift-version",
        "5",
        "-O",
        "-wmo",
        "-target",
        &target,
        "-sdk",
        sdk,
        "-parse-as-library",
        "-emit-library",
        "-module-name",
        "ChasmProbeSwiftUI",
        SWIFTUI,
        "-o",
    ];
    xcrun(args.iter().map(OsStr::new).chain([swiftui.as_os_str()]))?;
    Ok(())
}

fn xcrun(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<String, String> {
    let output = Command::new("xcrun")
        // Set for the Mac's own SDK, by Cargo among others.
        .env_remove("SDKROOT")
        .env_remove("MACOSX_DEPLOYMENT_TARGET")
        .args(["--sdk", "iphonesimulator"])
        .args(args)
        .output()
        .map_err(|e| format!("could not run xcrun: {e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    // Another Xcode may refuse these sources, which is no reason to refuse to
    // build all the rest.
    let errors = String::from_utf8_lossy(&output.stderr);
    let first = errors.lines().find(|line| line.contains("error:"));
    let first = first.or_else(|| errors.lines().next());
    Err(first.unwrap_or("xcrun failed").to_owned())
}

/// Names this version of the libraries' source: FNV-1a over its files.
fn fingerprint() -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in [PROBE, SWIFTUI].iter().flat_map(|f| fs::read(f).unwrap()) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}
