//! The compiled module, for the Xcode in use.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCE: &str = include_str!("lines.swift");
pub(crate) const MODULE: &str = "ChasmLines";
/// The oldest iOS that current Xcodes build for. Older parts of an app
/// can't import a module made for a later one.
const OLDEST: &str = "15.0";

/// The module and its library in a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlay {
    pub dir: PathBuf,
    /// Names the source and the compiler.
    pub key: String,
}

/// FNV-1a, which names things and protects nothing.
pub(crate) fn hash(parts: &[&str]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in parts.iter().flat_map(|p| p.bytes().chain([0])) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub(crate) fn arch() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "arm64"
    }
}

impl Overlay {
    /// Compiles the module under `home` unless it is there.
    pub fn ready(home: &Path) -> Result<Self, String> {
        let sdk = xcrun(&["--show-sdk-path"])?;
        let compiler = xcrun(&["swiftc", "--version"])?;
        let key = hash(&[SOURCE, &sdk, &compiler]);
        let dir = home.join(&key);
        let overlay = Self { dir, key };
        if overlay.dir.join(format!("lib{MODULE}.a")).is_file() {
            return Ok(overlay);
        }
        let making = home.join(format!(".{}.{}", overlay.key, std::process::id()));
        let io = |e: std::io::Error| format!("{}: {e}", making.display());
        fs::create_dir_all(&making).map_err(io)?;
        let made = compile(&making, sdk.trim()).and_then(|()| {
            match fs::rename(&making, &overlay.dir) {
                // Another build made it meanwhile.
                Err(_) if overlay.dir.is_dir() => Ok(()),
                other => other.map_err(io),
            }
        });
        if making.exists() {
            let _ = fs::remove_dir_all(&making);
        }
        made.map(|()| overlay)
    }
}

fn compile(dir: &Path, sdk: &str) -> Result<(), String> {
    let source = dir.join("lines.swift");
    fs::write(&source, SOURCE).map_err(|e| e.to_string())?;
    let path = |name: String| dir.join(name).display().to_string();
    let target = format!("{}-apple-ios{OLDEST}-simulator", arch());
    let (module, library) = (
        path(format!("{MODULE}.swiftmodule")),
        path(format!("lib{MODULE}.a")),
    );
    xcrun(&[
        "swiftc",
        "-sdk",
        sdk,
        "-target",
        &target,
        "-swift-version",
        "6",
        "-parse-as-library",
        "-O",
        "-wmo",
        // For the testable import that lets a target see the builders.
        "-enable-testing",
        "-emit-module",
        "-emit-library",
        "-static",
        "-module-name",
        MODULE,
        // Whatever imports the module asks the linker for the library.
        "-module-link-name",
        MODULE,
        "-emit-module-path",
        &module,
        "-o",
        &library,
        &source.display().to_string(),
    ])
    .map(drop)
}

fn xcrun(args: &[&str]) -> Result<String, String> {
    let out = Command::new("xcrun")
        .env_remove("SDKROOT")
        .args(["--sdk", "iphonesimulator"])
        .args(args)
        .output()
        .map_err(|e| format!("cannot run xcrun: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let told = String::from_utf8_lossy(&out.stderr);
    let error = told.lines().find(|l| l.contains("error:"));
    Err(error.unwrap_or("xcrun failed").trim().to_owned())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn the_module_compiles_once() {
        if xcrun(&["--show-sdk-path"]).is_err() {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let made = Overlay::ready(home.path()).unwrap();
        assert!(made.dir.join("ChasmLines.swiftmodule").is_file());
        assert_eq!(Overlay::ready(home.path()).unwrap(), made);
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 1);
    }
}
