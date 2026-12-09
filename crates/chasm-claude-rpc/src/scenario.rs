//! The checked-in `fake-claude` scenarios.
//!
//! A scenario is a directory of scripts under this crate's `scenarios/`:
//! `script-0` for the first process started, `script-1` for the next, and
//! so on. [`install`] copies one into the directory a test points
//! `FAKE_CLAUDE_DIR` at. The script format is documented in
//! `src/bin/fake-claude.rs`. [`fake_claude`] finds the binary for tests in
//! other crates, and [`cargo_bin`] finds any other workspace binary.

use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Every scenario, by directory name.
pub const NAMES: &[&str] = &[
    "streaming",
    "approval-pending",
    "background-task",
    "crash-mid-turn",
    "resume",
    "task-list",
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

/// A binary of the calling test's own package: `built`, the path
/// `env!("CARGO_BIN_EXE_<bin>")` names, unless the fixture variable `env`
/// names a copy. Cargo on macOS replaces `built` with a new file on every
/// build, even one that changes nothing, and macOS assesses each new
/// executable on its first run, which holds up every test starting it at
/// once for about a second, in each run. A fixture's copy is the same file
/// from one run to the next while the binary is unchanged.
pub fn own_bin(env: &str, built: &str) -> PathBuf {
    std::env::var_os(env).map_or_else(|| built.into(), PathBuf::from)
}

/// Path of an up-to-date binary `bin` of workspace package `package`
/// (a directory under `crates/`), for tests in other packages. `env`, if
/// set, names a prebuilt binary to use instead: under nextest,
/// `scripts/build-test-fixture` sets it once per run. It is exported to
/// every test there, so it must not be a variable the product reads.
///
/// Cargo only exposes a binary's path to its own package's tests, so this
/// runs `cargo build` for it (a quick no-op once built) into
/// `target/fixtures`. The separate target directory keeps that build from
/// invalidating, or waiting on, the build running the tests. Panics if the
/// build fails. Callers cache the result.
///
/// Cargo links the binary into `debug/` again on every build, removing it
/// first, so another test's build can make that path briefly missing. The
/// path returned is a copy named by the binary's length and modification
/// time, which no build replaces.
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
    let exe = executable(&output.stdout, bin)
        .unwrap_or_else(|| panic!("cargo reported no {bin} executable"));
    stable_copy(&exe, bin, &workspace.join("target/fixtures/bin"))
        .unwrap_or_else(|e| panic!("cannot copy {}: {e}", exe.display()))
}

/// Copies `exe` into `dir` under a name unique to its contents' version,
/// unless that copy exists. Retries while a concurrent build re-links it.
fn stable_copy(exe: &Path, name: &str, dir: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let mut tries = 0;
    loop {
        let attempt = (|| -> io::Result<PathBuf> {
            // Read through one handle, so the bytes copied are those the
            // name was taken from even if cargo relinks `exe` meanwhile.
            let mut source = std::fs::File::open(exe)?;
            let meta = source.metadata()?;
            let mtime = meta
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let stable = dir.join(format!("{name}-{}-{mtime}", meta.len()));
            if !stable.exists() {
                static SEQ: AtomicU64 = AtomicU64::new(0);
                let seq = SEQ.fetch_add(1, Ordering::Relaxed);
                let tmp = dir.join(format!("{name}.{}.{seq}.tmp", std::process::id()));
                let mut copy = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o755)
                    .open(&tmp)?;
                io::copy(&mut source, &mut copy)?;
                drop(copy);
                std::fs::rename(&tmp, &stable)?;
            }
            Ok(stable)
        })();
        match attempt {
            Err(e) if e.kind() == io::ErrorKind::NotFound && tries < 100 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            result => return result,
        }
    }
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
