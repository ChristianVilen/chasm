//! How a build ID is derived from the workspace sources, shared by the build
//! script and the tests.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What goes into a binary: the workspace manifest, lockfile and
/// toolchain, each crate's manifest, build script, `src/` and
/// `migrations/`, and the vendored crates' manifests and `src/`. Tests are
/// left out, so editing them keeps the ID.
pub fn inputs(workspace: &Path) -> io::Result<Vec<PathBuf>> {
    let mut inputs = vec![
        workspace.join("Cargo.toml"),
        workspace.join("Cargo.lock"),
        workspace.join("rust-toolchain.toml"),
    ];
    for entry in fs::read_dir(workspace.join("crates"))? {
        let dir = entry?.path();
        if !dir.is_dir() {
            continue;
        }
        for name in ["Cargo.toml", "build.rs", "src", "migrations"] {
            let path = dir.join(name);
            if path.exists() {
                inputs.push(path);
            }
        }
    }
    // Patched crates compiled into the binaries, such as the PTY shim's
    // terminal emulator.
    if let Ok(vendored) = fs::read_dir(workspace.join("vendor")) {
        for entry in vendored {
            let dir = entry?.path();
            for name in ["Cargo.toml", "build.rs", "src"] {
                inputs.push(dir.join(name));
            }
        }
    }
    inputs.retain(|path| path.exists());
    inputs.sort();
    Ok(inputs)
}

/// FNV-1a over every file under `inputs`, in path order: each one's path
/// relative to `workspace`, length and contents. Hidden files, such as
/// editor swap files and `.DS_Store`, are skipped.
pub fn source_hash(workspace: &Path, inputs: &[PathBuf]) -> io::Result<u64> {
    fn collect(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
        if path
            .file_name()
            .is_some_and(|n| n.as_encoded_bytes().starts_with(b"."))
        {
            return Ok(());
        }
        if path.is_dir() {
            for entry in fs::read_dir(path)? {
                collect(&entry?.path(), files)?;
            }
        } else {
            files.push(path.to_owned());
        }
        Ok(())
    }
    fn feed(hash: &mut u64, bytes: &[u8]) {
        for &byte in bytes {
            *hash = (*hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    let mut files = Vec::new();
    for input in inputs {
        collect(input, &mut files)?;
    }
    files.sort();
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for file in files {
        let relative = file.strip_prefix(workspace).unwrap_or(&file);
        feed(&mut hash, relative.as_os_str().as_encoded_bytes());
        let contents = fs::read(&file)?;
        feed(&mut hash, &(contents.len() as u64).to_le_bytes());
        feed(&mut hash, &contents);
    }
    Ok(hash)
}
