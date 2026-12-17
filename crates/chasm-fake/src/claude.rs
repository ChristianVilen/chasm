//! The checked-in `fake-claude` scenarios.
//!
//! A scenario is a directory of scripts under `chasm-claude`'s
//! `scenarios/`: `script-0` for the first process started, `script-1` for
//! the next, and so on. [`install`] copies one into the directory a test
//! points `FAKE_CLAUDE_DIR` at. The script format is documented in
//! `src/bin/fake-claude.rs`. [`fake_claude`] finds the binary for tests in
//! other crates.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::locate::cargo_bin;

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
        .join("../chasm-claude/scenarios")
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

/// Path of an up-to-date `fake-claude` binary, for tests outside this
/// crate. See [`cargo_bin`].
pub fn fake_claude() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| cargo_bin("chasm-fake", "fake-claude", FAKE_CLAUDE_ENV))
}

/// Encode the checkout as one directory name under the fixture's projects.
pub fn project_name(cwd: &str) -> String {
    #[cfg(windows)]
    return cwd.replace(['/', '.', '\\', ':'], "-");
    #[cfg(unix)]
    cwd.replace(['/', '.'], "-")
}
