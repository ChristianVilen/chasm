//! The checked-in `fake-claude` scenarios.
//!
//! A scenario is a directory of scripts under this crate's `scenarios/`:
//! `script-0` for the first process started, `script-1` for the next, and
//! so on. [`install`] copies one into the directory a test points
//! `FAKE_CLAUDE_DIR` at. The script format is documented in
//! `src/bin/fake-claude.rs`.

use std::io;
use std::path::{Path, PathBuf};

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
