//! Finding the binaries tests run.

use std::io;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use chasm_core::channel::CHANNEL_ENV;
#[cfg(unix)]
use chasm_core::channel::{Channel, ChannelPaths};

/// Run a chasm binary with the same platform defaults as ChannelPaths::new,
/// on a test channel no other command has. The channel in the test's own
/// environment is the user's: a terminal of the installed app names `stable`
/// there. A caller that has a channel sets [`CHANNEL_ENV`] to it, and removes
/// what the binary leaves on it with [`remove_channel`].
pub fn channel_command(binary: impl AsRef<std::ffi::OsStr>) -> Command {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let channel = format!(
        "test-cmd-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let mut command = Command::new(binary);
    command.env(CHANNEL_ENV, channel);
    #[cfg(windows)]
    command
        .env_remove("CHASM_LOCALAPPDATA")
        .env_remove("LOCALAPPDATA");
    command
        .env_remove("CHASM_CHANNEL_DATA_DIR")
        .env_remove("CHASM_CHANNEL_RUNTIME_DIR")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_RUNTIME_DIR");
    command
}

/// Removes the runtime and data directories, crash reports included, that
/// binaries started by [`channel_command`] made for the test channel
/// `channel`. Panics on a channel that isn't named `test-`.
#[cfg(unix)]
pub fn remove_channel(channel: &str) {
    assert!(channel.starts_with("test-"), "{channel} is no test channel");
    let paths = ChannelPaths::new(
        Channel::parse(channel).unwrap(),
        &std::env::home_dir().unwrap(),
        // SAFETY: no preconditions.
        unsafe { libc::geteuid() },
    );
    for dir in [&paths.runtime_dir, &paths.data_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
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

/// The workspace root, from the `CARGO_MANIFEST_DIR` that Cargo and nextest
/// give a test of any workspace package, `<workspace>/crates/<package>`.
/// Read at run time rather than compiled in, so this crate compiles alike in
/// every checkout and stays in shared build caches. Panics outside a test.
pub fn workspace() -> PathBuf {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .expect("CARGO_MANIFEST_DIR is set: run under cargo test or nextest");
    Path::new(&manifest_dir)
        .ancestors()
        .nth(2)
        .expect("CARGO_MANIFEST_DIR is <workspace>/crates/<package>")
        .to_owned()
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
    let workspace = &workspace();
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
            let stable = dir.join(chasm_core::os::binary(&format!(
                "{name}-{}-{mtime}",
                meta.len()
            )));
            if !stable.exists() {
                static SEQ: AtomicU64 = AtomicU64::new(0);
                let seq = SEQ.fetch_add(1, Ordering::Relaxed);
                let tmp = dir.join(format!("{name}.{}.{seq}.tmp", std::process::id()));
                let mut options = std::fs::OpenOptions::new();
                #[cfg(unix)]
                options.mode(0o755);
                let mut copy = options.write(true).create_new(true).open(&tmp)?;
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
