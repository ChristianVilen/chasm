//! Helpers the lifecycle and parity tests share.

#![allow(clippy::disallowed_methods)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// A program on the test's own `PATH`.
pub fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// The git on the test's `PATH`, as the binary itself. On macOS
/// `/usr/bin/git` only finds the developer tools' git through `xcrun` and
/// runs it, which triples what each of the tests' many git calls costs.
pub fn real_git() -> &'static Path {
    static GIT: OnceLock<PathBuf> = OnceLock::new();
    GIT.get_or_init(|| {
        let git = on_path("git").expect("git on PATH");
        if cfg!(target_os = "macos") && git == Path::new("/usr/bin/git") {
            let found = Command::new("xcrun").args(["--find", "git"]).output();
            if let Some(out) = found.ok().filter(|o| o.status.success()) {
                let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
                if path.is_file() {
                    return path;
                }
            }
        }
        git
    })
}

/// Makes `link` an executable running `script`, a hard link to one copy
/// every test with the same script shares. macOS assesses each executable
/// file the first time it runs, which takes a fifth of a second and queues
/// behind every other assessment; a script written for each test would be
/// assessed in each. A script that differs per test reads what differs
/// from its environment instead. Where the two are on different
/// filesystems, as a Linux tmpfs `/tmp` is, it is a copy, which no system
/// assesses.
pub fn link_script(link: &Path, script: &str) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    script.hash(&mut hasher);
    let shared =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("script-{:016x}", hasher.finish()));
    // Written once: a new file is assessed again.
    if !shared.exists() {
        // Named for this call alone: tests can be threads of one process.
        let tmp = tempfile::Builder::new()
            .prefix("script-")
            .suffix(".tmp")
            .tempfile_in(shared.parent().unwrap())
            .unwrap()
            .into_temp_path();
        fs::write(&tmp, script).unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).unwrap();
        // The first copy stays: tests racing to write it don't replace it.
        match fs::hard_link(&tmp, &shared) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            linked => linked.unwrap(),
        }
        tmp.close().unwrap();
    }
    match fs::hard_link(&shared, link) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            fs::copy(&shared, link).unwrap();
        }
        linked => linked.unwrap(),
    }
}
