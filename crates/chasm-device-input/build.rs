//! Compiles the guest helper in `src/guest` for the iOS simulator and embeds
//! it in the crate, so that it always matches the host code beside it and
//! needs no place in the app bundle.
//!
//! That takes a Mac with an Xcode that accepts it. Elsewhere, and with the
//! Command Line Tools alone, the crate builds without a helper and reports that
//! at run time. A release build for macOS on a Mac fails instead.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCES: [&str; 3] = ["main.m", "tree.m", "text.m"];

fn main() {
    let guest = Path::new("src/guest");
    println!("cargo:rerun-if-changed=src/guest");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=CHASM_RELEASE");
    println!("cargo:rustc-check-cfg=cfg(has_guest_helper)");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") || !cfg!(target_os = "macos") {
        return;
    }

    let build = fingerprint(guest);
    println!("cargo:rustc-env=CHASM_HELPER_BUILD={build}");
    let helper = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("chasm-guest-helper");
    match compile(guest, &helper, &build) {
        Ok(()) => println!("cargo:rustc-cfg=has_guest_helper"),
        Err(why) if env::var("CHASM_RELEASE").as_deref() == Ok("1") => {
            panic!("a release needs the iOS simulator helper: {why}")
        }
        Err(why) => println!(
            "cargo:warning=built without the iOS simulator helper, so device trees and text \
             will be unavailable: {why}"
        ),
    }
}

fn compile(guest: &Path, helper: &Path, build: &str) -> Result<(), String> {
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => return Err(format!("no simulator runs on {other:?}")),
    };
    let output = Command::new("xcrun")
        // Set for the Mac's own SDK, by Cargo among others.
        .env_remove("SDKROOT")
        .env_remove("MACOSX_DEPLOYMENT_TARGET")
        .args(["--sdk", "iphonesimulator", "clang", "-arch", arch])
        .args(["-mios-simulator-version-min=17.0", "-fobjc-arc", "-O2"])
        .args(["-Wall", "-Wextra", "-Wno-unused-parameter", "-Werror"])
        .arg(format!("-DCHASM_HELPER_BUILD=\"{build}\""))
        .args(["-framework", "Foundation", "-framework", "CoreGraphics"])
        .args(SOURCES.map(|name| guest.join(name)))
        .arg("-o")
        .arg(helper)
        .output()
        .map_err(|e| format!("could not run xcrun: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    // Another Xcode may refuse these sources, which is no reason to refuse to
    // build all the rest.
    let errors = String::from_utf8_lossy(&output.stderr);
    let first = errors.lines().find(|line| line.contains("error:"));
    let first = first.or_else(|| errors.lines().next());
    Err(first.unwrap_or("xcrun failed").to_owned())
}

/// Names this version of the helper's source: FNV-1a over its files.
fn fingerprint(guest: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut files: Vec<PathBuf> = SOURCES.iter().map(|n| guest.join(n)).collect();
    files.push(guest.join("helper.h"));
    for byte in files.iter().flat_map(|f| fs::read(f).unwrap()) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}
