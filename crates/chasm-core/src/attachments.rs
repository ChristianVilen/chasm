//! The channel's attachment store: the files prompts carry, each named by
//! the lowercase hex SHA-256 of its content, under `attachments/` in the
//! channel's data directory. Files are written once and never change, so
//! any number of drafts, prompts and transcript items can name one.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::channel::ChannelPaths;

/// The directory of `paths`' attachment store.
pub fn dir(paths: &ChannelPaths) -> PathBuf {
    paths.data_dir.join("attachments")
}

/// The file of the attachment named `id`, a lowercase hex SHA-256.
pub fn path(paths: &ChannelPaths, id: &str) -> PathBuf {
    dir(paths).join(id)
}

/// The name `bytes` have in the store.
pub fn id_of(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Puts `bytes` in the store, if not there already, and returns their
/// name. The file appears whole or not at all, readable by the user
/// alone; one there that holds other bytes is replaced.
pub fn store(paths: &ChannelPaths, bytes: &[u8]) -> io::Result<String> {
    let id = id_of(bytes);
    let dir = dir(paths);
    let target = dir.join(&id);
    let kept = fs::symlink_metadata(&target)
        .is_ok_and(|m| m.file_type().is_file() && m.len() == bytes.len() as u64)
        && fs::read(&target).is_ok_and(|held| held == bytes);
    if kept {
        return Ok(id);
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    write_new(&dir, &target, bytes)?;
    Ok(id)
}

fn write_new(dir: &Path, target: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".tmp-{}-{n}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, target));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::Channel;

    #[test]
    fn stores_by_content() {
        let home = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse("dev-x").unwrap(), home.path(), 501);
        let id = store(&paths, b"hello").unwrap();
        assert_eq!(
            id,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(fs::read(path(&paths, &id)).unwrap(), b"hello");
        assert_eq!(store(&paths, b"hello").unwrap(), id);
        assert_eq!(fs::read_dir(dir(&paths)).unwrap().count(), 1);
    }
}
