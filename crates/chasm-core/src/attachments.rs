//! The channel's attachment store: the files prompts carry, each named by
//! the lowercase hex SHA-256 of its content, under `attachments/` in the
//! channel's data directory. Files are written once and never change, so
//! any number of drafts, prompts and transcript items can name one. chasmd
//! deletes a file no draft or prompt names once it wasn't stored or sent
//! for its retention window; storing it again counts as storing it, and
//! sending it to an agent ([`refresh`]) does too. An agent sees each
//! file's path and may pass it on by path alone, in text no list names,
//! so a file stays at least a retention window past its last send.
//!
//! A text the agent gets by file also has a name under `pastes/` beside
//! the store, ending in `.txt` so tools take it as text ([`text_file`]).
//! Agents may read that directory without asking, which is why it holds
//! nothing else.

use std::fs;
#[cfg(unix)]
use std::io::Read;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::channel::ChannelPaths;

/// The directory of `paths`' attachment store.
pub fn dir(paths: &ChannelPaths) -> PathBuf {
    dir_in(&paths.data_dir)
}

/// The directory of the attachment store of the channel whose data
/// directory is `data_dir`, which may be on another machine.
pub fn dir_in(data_dir: &Path) -> PathBuf {
    data_dir.join("attachments")
}

/// The file of the attachment named `id`, a lowercase hex SHA-256.
pub fn path(paths: &ChannelPaths, id: &str) -> PathBuf {
    dir(paths).join(id)
}

/// The directory of the texts agents get by file, in the channel's data
/// directory `data_dir`.
pub fn texts_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("pastes")
}

/// The file of the text named `id` for an agent to read, which may not be
/// there yet ([`text_file`]).
pub fn text_path(paths: &ChannelPaths, id: &str) -> PathBuf {
    texts_dir(&paths.data_dir).join(format!("{id}.txt"))
}

/// [`text_path`] of the stored text named `id`, made if it isn't there:
/// the stored file under another name, so both have one modification time,
/// or a copy where the file system has no hard links.
pub fn text_file(paths: &ChannelPaths, id: &str) -> io::Result<PathBuf> {
    let (stored, target) = (path(paths, id), text_path(paths, id));
    if same_file(&stored, &target) {
        return Ok(target);
    }
    let dir = texts_dir(&paths.data_dir);
    crate::os::private_dir().recursive(true).create(&dir)?;
    let tmp = tmp_name(&dir);
    let made = fs::hard_link(&stored, &tmp)
        .or_else(|_| {
            let mut from = fs::File::open(&stored)?;
            let mut to = crate::os::private_file()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            io::copy(&mut from, &mut to).map(drop)
        })
        .and_then(|()| fs::rename(&tmp, &target));
    // Renaming one name of a file over another of it leaves both.
    let _ = fs::remove_file(&tmp);
    made.map(|()| target)
}

/// Whether `a` and `b` name one file.
#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    let id = |p: &Path| fs::symlink_metadata(p).ok().map(|m| (m.dev(), m.ino()));
    id(a).is_some_and(|a| Some(a) == id(b))
}

#[cfg(not(unix))]
fn same_file(_: &Path, _: &Path) -> bool {
    false
}

/// The name `bytes` have in the store.
pub fn id_of(bytes: &[u8]) -> String {
    chunks_id(&[bytes])
}

fn chunks_id(chunks: &[impl AsRef<[u8]>]) -> String {
    use std::fmt::Write as _;

    let mut hasher = Sha256::new();
    for chunk in chunks {
        hasher.update(chunk.as_ref());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Puts `bytes` in the store, if not there already, and returns their
/// name. The file appears whole or not at all, readable by the user
/// alone; one there that holds other bytes is replaced. One kept gets
/// the current time as its modification time.
pub fn store(paths: &ChannelPaths, bytes: &[u8]) -> io::Result<String> {
    store_chunks(paths, &[bytes])
}

/// Like [`store`], hashing and writing `chunks` sequentially without
/// concatenating them into one contiguous allocation.
pub fn store_chunks(paths: &ChannelPaths, chunks: &[impl AsRef<[u8]>]) -> io::Result<String> {
    store_in(&dir(paths), chunks)
}

/// [`store_chunks`], for a store in the directory `dir`.
pub(crate) fn store_in(dir: &Path, chunks: &[impl AsRef<[u8]>]) -> io::Result<String> {
    let id = chunks_id(chunks);
    #[cfg(unix)]
    let len = chunks.iter().map(|c| c.as_ref().len() as u64).sum::<u64>();
    let target = dir.join(&id);
    // Refreshed, then found still in place: chasmd moves a file aside
    // before it deletes it, and puts back one refreshed meanwhile.
    #[cfg(unix)]
    let kept = fs::symlink_metadata(&target)
        .is_ok_and(|m| m.file_type().is_file() && m.len() == len)
        && fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&target)
            .and_then(|mut f| {
                if !matches_chunks(&mut f, chunks)? {
                    return Ok(false);
                }
                f.set_modified(std::time::SystemTime::now())?;
                let inode = f.metadata()?.ino();
                Ok(fs::symlink_metadata(&target)?.ino() == inode)
            })
            .unwrap_or(false);
    #[cfg(unix)]
    if kept {
        return Ok(id);
    }
    crate::os::private_dir().recursive(true).create(dir)?;
    write_new(dir, &target, chunks)?;
    Ok(id)
}

#[cfg(unix)]
fn matches_chunks(file: &mut fs::File, chunks: &[impl AsRef<[u8]>]) -> io::Result<bool> {
    let mut buf = [0u8; 64 * 1024];
    for chunk in chunks {
        for part in chunk.as_ref().chunks(buf.len()) {
            file.read_exact(&mut buf[..part.len()])?;
            if buf[..part.len()] != *part {
                return Ok(false);
            }
        }
    }
    let mut extra = [0u8; 1];
    Ok(file.read(&mut extra)? == 0)
}

/// Marks the file of the attachment named `id` used now, as a store of
/// it would; a file that isn't there is left alone.
pub fn refresh(paths: &ChannelPaths, id: &str) {
    let refreshed = fs::OpenOptions::new()
        .write(true)
        .open(path(paths, id))
        .and_then(|f| f.set_modified(std::time::SystemTime::now()));
    if let Err(e) = refreshed
        && e.kind() != io::ErrorKind::NotFound
    {
        eprintln!("chasmd: cannot refresh attachment {id}: {e}");
    }
}

/// A name in `dir` for a file being written.
fn tmp_name(dir: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".tmp-{}-{n}", std::process::id()))
}

fn write_new(dir: &Path, target: &Path, chunks: &[impl AsRef<[u8]>]) -> io::Result<()> {
    let tmp = tmp_name(dir);
    let mut file = crate::os::private_file()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let written = (|| -> io::Result<()> {
        for chunk in chunks {
            file.write_all(chunk.as_ref())?;
        }
        file.sync_all()?;
        #[cfg(windows)]
        drop(file);
        fs::rename(&tmp, target)
    })();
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
    fn a_text_has_a_file_of_its_own_that_follows_the_stored_one() {
        let home = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse("dev-x").unwrap(), home.path(), 501);
        assert!(text_file(&paths, &"0".repeat(64)).is_err());
        let id = store(&paths, b"hello").unwrap();
        let file = text_file(&paths, &id).unwrap();
        assert_eq!(file, text_path(&paths, &id));
        assert!(
            file.to_str()
                .unwrap()
                .ends_with(&format!("/pastes/{id}.txt"))
        );
        assert_eq!(fs::read(&file).unwrap(), b"hello");
        assert_eq!(text_file(&paths, &id).unwrap(), file);
        // Only the text is there, for the user alone.
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&file), 0o600);
            assert_eq!(mode(file.parent().unwrap()), 0o700);
        }
        // A stored file written anew is the text's again.
        fs::write(path(&paths, &id), b"wrong").unwrap();
        store(&paths, b"hello").unwrap();
        text_file(&paths, &id).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"hello");
    }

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
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1);
        fs::File::options()
            .write(true)
            .open(path(&paths, &id))
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(store(&paths, b"hello").unwrap(), id);
        assert_eq!(fs::read_dir(dir(&paths)).unwrap().count(), 1);
        let touched = fs::metadata(path(&paths, &id)).unwrap().modified().unwrap();
        assert!(touched > old, "storing again refreshes its time");

        fs::File::options()
            .write(true)
            .open(path(&paths, &id))
            .unwrap()
            .set_modified(old)
            .unwrap();
        refresh(&paths, &id);
        let touched = fs::metadata(path(&paths, &id)).unwrap().modified().unwrap();
        assert!(touched > old, "a refresh refreshes its time");
        refresh(&paths, &"0".repeat(64));
        assert!(!path(&paths, &"0".repeat(64)).exists());

        // Multi-chunk store matches single-slice store and replaces corrupted files.
        let chunked = store_chunks(&paths, &[&b"hel"[..], &b"lo"[..]]).unwrap();
        assert_eq!(chunked, id);
        fs::write(path(&paths, &id), b"wrong").unwrap();
        assert_eq!(
            store_chunks(&paths, &[&b"hel"[..], &b"lo"[..]]).unwrap(),
            id
        );
        assert_eq!(fs::read(path(&paths, &id)).unwrap(), b"hello");
    }
}
