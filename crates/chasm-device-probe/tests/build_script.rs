//! What the build script does with an Xcode that refuses the sources it
//! compiles for the simulator.
#![cfg(target_os = "macos")]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

/// Runs the build script with an `xcrun` that fails as a compiler does.
fn build(dir: &Path, release: bool) -> Output {
    let script = dir.join("build-script");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let compiled = Command::new(rustc)
        .args(["--edition", "2024", "build.rs", "-o"])
        .arg(&script)
        .status();
    assert!(compiled.unwrap().success());
    let xcrun = dir.join("xcrun");
    let refuses = "#!/bin/sh\necho 'In file included from x' >&2\n\
                   echo 'src/library/probe.m:7:1: error: no such thing' >&2\nexit 1\n";
    std::fs::write(&xcrun, refuses).unwrap();
    std::fs::set_permissions(&xcrun, std::fs::Permissions::from_mode(0o755)).unwrap();
    Command::new(script)
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .env("OUT_DIR", dir)
        .env("CARGO_CFG_TARGET_OS", "macos")
        .env("CARGO_CFG_TARGET_ARCH", "aarch64")
        .env("CHASM_RELEASE", if release { "1" } else { "" })
        .output()
        .unwrap()
}

#[test]
fn only_a_release_needs_sources_that_xcode_accepts() {
    let dir = tempfile::tempdir().unwrap();
    let plain = build(dir.path(), false);
    let told = String::from_utf8(plain.stdout).unwrap();
    assert!(plain.status.success(), "{told}");
    let warning = told.lines().find(|l| l.starts_with("cargo:warning="));
    assert!(warning.unwrap().ends_with("error: no such thing"), "{told}");
    assert!(!told.contains("rustc-cfg=has_"), "{told}");

    assert!(!build(dir.path(), true).status.success());
}
