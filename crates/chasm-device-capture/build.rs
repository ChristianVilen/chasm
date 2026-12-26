//! Compiles the conversion shader for macOS.
//!
//! The Metal compiler is a separate download of Xcode's, so a Mac may lack
//! it, and no other system has it. The crate then embeds the shader's source,
//! which macOS compiles when capture starts, in some tens of milliseconds.
//! A release build, `CHASM_RELEASE=1`, fails instead, so that no user's Mac
//! compiles the shader whenever a device opens.

use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCE: &str = "src/convert.metal";

fn main() {
    println!("cargo::rustc-check-cfg=cfg(chasm_metallib)");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={SOURCE}");
    println!("cargo::rerun-if-env-changed=CHASM_RELEASE");
    println!("cargo::rerun-if-env-changed=DEVELOPER_DIR");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let error = if cfg!(target_os = "macos") {
        compile(&out).err()
    } else {
        Some("the Metal compiler runs only on macOS".to_owned())
    };
    let Some(error) = error else {
        println!("cargo::rustc-cfg=chasm_metallib");
        return;
    };
    if std::env::var("CHASM_RELEASE").as_deref() == Ok("1") {
        println!(
            "cargo::error=a release needs {SOURCE} compiled: {error}. \
             `xcodebuild -downloadComponent MetalToolchain` installs the compiler."
        );
        return;
    }
    // A lint of the macOS code on another system isn't missing anything.
    if cfg!(target_os = "macos") {
        println!(
            "cargo::warning=device capture will compile its shader when it starts: {error}. \
             `xcodebuild -downloadComponent MetalToolchain` installs the compiler."
        );
    }
}

fn compile(out: &Path) -> Result<(), String> {
    let air = out.join("convert.air");
    let library = out.join("convert.metallib");
    run(Command::new("xcrun")
        .args(["-sdk", "macosx", "metal", "-c", "-Werror"])
        .args(["-mmacosx-version-min=14.0", SOURCE, "-o"])
        .arg(&air))?;
    run(Command::new("xcrun")
        .args(["-sdk", "macosx", "metallib"])
        .arg(&air)
        .arg("-o")
        .arg(&library))
}

fn run(command: &mut Command) -> Result<(), String> {
    let output = command
        .output()
        .map_err(|error| format!("couldn't run {:?}: {error}", command.get_program()))?;
    if output.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&output.stderr);
    // One line, as cargo's directives need.
    Err(text
        .lines()
        .map(str::trim)
        .find(|line| line.contains("error"))
        .or_else(|| text.lines().next())
        .unwrap_or("the Metal compiler failed without a message")
        .to_owned())
}
