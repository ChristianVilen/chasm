//! The checked-in `fake-claude` scenarios.
//!
//! A scenario is a directory of scripts under this crate's `scenarios/`:
//! `script-0` for the first process started, `script-1` for the next, and
//! so on. [`install`] copies one into the directory a test points
//! `FAKE_CLAUDE_DIR` at. The script format is documented in
//! `src/bin/fake-claude.rs`. [`fake_claude`] finds the binary for tests in
//! other crates, and [`cargo_bin`] finds any other workspace binary.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Every scenario, by directory name.
pub const NAMES: &[&str] = &[
    "streaming",
    "approval-pending",
    "background-task",
    "crash-mid-turn",
    "resume",
];

/// The directory holding scenario `name`.
pub fn dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("scenarios")
        .join(name)
}

/// Copies scenario `name`'s scripts into `fake_dir`.
pub fn install(name: &str, fake_dir: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(dir(name))? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_file() && name.to_string_lossy().starts_with("script-") {
            std::fs::copy(entry.path(), fake_dir.join(name))?;
        }
    }
    Ok(())
}

/// Environment variable naming a prebuilt `fake-claude` to use instead of
/// building one.
pub const FAKE_CLAUDE_ENV: &str = "CHASM_FAKE_CLAUDE";

/// Path of an up-to-date `fake-claude` binary, for tests outside this crate.
/// See [`cargo_bin`].
pub fn fake_claude() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| cargo_bin("chasm-claude-rpc", "fake-claude", FAKE_CLAUDE_ENV))
}

/// Path of an up-to-date binary `bin` of workspace package `package`
/// (a directory under `crates/`), for tests in other packages. `env`, if
/// set, names a prebuilt binary to use instead.
///
/// Cargo only exposes a binary's path to its own package's tests, so this
/// runs `cargo build` for it (a quick no-op once built) into
/// `target/fixtures`. The separate target directory keeps that build from
/// invalidating, or waiting on, the build running the tests. Panics if the
/// build fails. Callers cache the result.
pub fn cargo_bin(package: &str, bin: &str, env: &str) -> PathBuf {
    if let Some(path) = std::env::var_os(env) {
        return path.into();
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let manifest = workspace.join("crates").join(package).join("Cargo.toml");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(workspace)
        .args(["build", "-j", "2", "--locked", "--message-format=json"])
        .args(["--bin", bin, "--manifest-path"])
        .arg(manifest)
        .arg("--target-dir")
        .arg(workspace.join("target/fixtures"))
        .stderr(Stdio::inherit())
        .output()
        .unwrap_or_else(|e| panic!("run cargo build for {bin}: {e}"));
    assert!(output.status.success(), "cargo build for {bin} failed");
    executable(&output.stdout, bin).unwrap_or_else(|| panic!("cargo reported no {bin} executable"))
}

/// The executable of binary target `name` in `cargo --message-format=json`
/// output.
fn executable(messages: &[u8], name: &str) -> Option<PathBuf> {
    messages
        .split(|&b| b == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == name)
        .find_map(|m| m["executable"].as_str().map(PathBuf::from))
}
