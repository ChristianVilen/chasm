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
//! only what the user gave them: these texts, and the files sent here from
//! another machine ([`Incoming`]), each under its own name in a directory
//! of its own, as `pastes/<id>/demo.mov`. Such a file is kept and deleted by
//! the same rules, its directory's modification time standing for when it
//! was last stored or sent.

use std::fs;
#[cfg(unix)]
use std::io::Read;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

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

/// The longest name a file keeps, in bytes, as file systems have it.
const MAX_FILE_NAME: usize = 255;
/// How long a file being received may go without a write before it is taken
/// for one whose writer died.
const PARTIAL_KEPT: Duration = Duration::from_secs(60 * 60);
/// What the directory of a file being received starts with.
const PARTIAL: &str = ".tmp-";

/// A file from another machine on its way into [`texts_dir`]. It is whole
/// under its final path or not there at all: dropped before
/// [`Self::finish`], it is deleted.
pub struct Incoming {
    file: Option<fs::File>,
    partial: PathBuf,
    /// Its directory once it is whole.
    dir: PathBuf,
    name: String,
}

impl Incoming {
    /// Starts a file sent as `name`, which another machine chose and so may
    /// be anything ([`safe_name`]).
    pub fn new(paths: &ChannelPaths, name: &str) -> io::Result<Self> {
        let texts = texts_dir(&paths.data_dir);
        crate::os::private_dir().recursive(true).create(&texts)?;
        sweep_partial(&texts);
        let id = ulid::Ulid::generate().to_string();
        let partial = texts.join(format!("{PARTIAL}{id}"));
        crate::os::private_dir().create(&partial)?;
        let mut incoming = Self {
            file: None,
            dir: texts.join(id),
            name: safe_name(name),
            partial,
        };
        let file = crate::os::private_file()
            .write(true)
            .create_new(true)
            .open(incoming.partial.join(&incoming.name))?;
        incoming.file = Some(file);
        Ok(incoming)
    }

    /// Writes what was given so far to the disk.
    pub fn sync(&mut self) -> io::Result<()> {
        self.open()?.sync_data()
    }

    /// Makes it the file it was sent as, and returns its path.
    pub fn finish(mut self) -> io::Result<PathBuf> {
        self.open()?.sync_all()?;
        self.file = None;
        fs::rename(&self.partial, &self.dir)?;
        Ok(self.dir.join(&self.name))
    }

    fn open(&mut self) -> io::Result<&mut fs::File> {
        (self.file.as_mut()).ok_or_else(|| io::Error::other("the file is closed"))
    }
}

impl Write for Incoming {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.open()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.open()?.flush()
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        self.file = None;
        // Gone under this name once it is finished.
        let _ = fs::remove_dir_all(&self.partial);
    }
}

/// `name` as one a file can have in a directory of its own: its last part,
/// with what could break a line or hide its ending replaced, cut to what a
/// file system takes with its extension kept.
pub fn safe_name(name: &str) -> String {
    let last = name.rsplit('/').next().unwrap_or_default();
    let name: String = (last.chars())
        .map(|c| match c {
            '\\' => '_',
            '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let name = name.trim();
    if matches!(name, "" | "." | "..") {
        return "file".to_owned();
    }
    if name.len() <= MAX_FILE_NAME {
        return name.to_owned();
    }
    let extension = (name.rfind('.').map(|dot| &name[dot..]))
        .filter(|e| e.len() <= 16)
        .unwrap_or_default();
    let mut end = MAX_FILE_NAME - extension.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &name[..end])
}

/// Deletes files in `texts` whose writer died before they were whole.
pub fn sweep_partial(texts: &Path) {
    let quiet = |dir: &Path| {
        let written = (fs::read_dir(dir).ok()?.flatten())
            .filter_map(|e| e.metadata().ok()?.modified().ok())
            .chain(fs::symlink_metadata(dir).ok()?.modified().ok())
            .max()?;
        written.elapsed().ok()
    };
    for entry in fs::read_dir(texts).into_iter().flatten().flatten() {
        let partial = (entry.file_name().to_str()).is_some_and(|n| n.starts_with(PARTIAL));
        let path = entry.path();
        if partial
            && entry.file_type().is_ok_and(|t| t.is_dir())
            && quiet(&path).is_some_and(|quiet| quiet >= PARTIAL_KEPT)
        {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// The ID of the file at `path` if it is one that came from another machine
/// ([`Incoming`]) into the data directory `data_dir`. Its directory has it
/// as its name.
pub fn incoming_id<'a>(data_dir: &Path, path: &'a str) -> Option<&'a str> {
    let dir = Path::new(path).parent()?;
    let id = dir.file_name()?.to_str()?;
    (dir.parent()? == texts_dir(data_dir) && is_incoming_id(id)).then_some(id)
}

/// Whether `name` is one the directory of an [`Incoming`] file has.
pub fn is_incoming_id(name: &str) -> bool {
    ulid::Ulid::from_string(name).is_ok_and(|id| id.to_string() == name)
}

/// Marks the file from another machine named `id` used now, as [`refresh`]
/// does one of the store.
pub fn refresh_incoming(data_dir: &Path, id: &str) {
    let refreshed = fs::File::open(texts_dir(data_dir).join(id))
        .and_then(|dir| dir.set_modified(SystemTime::now()));
    if let Err(e) = refreshed
        && e.kind() != io::ErrorKind::NotFound
    {
        eprintln!("chasmd: cannot refresh file {id}: {e}");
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

    fn names(dir: &Path) -> Vec<String> {
        (fs::read_dir(dir).into_iter().flatten().flatten())
            .map(|e| e.file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn a_file_from_elsewhere_keeps_its_name_in_a_directory_of_its_own() {
        let home = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse("dev-x").unwrap(), home.path(), 501);
        let texts = texts_dir(&paths.data_dir);
        let put = |name: &str, bytes: &[u8]| {
            let mut file = Incoming::new(&paths, name).unwrap();
            file.write_all(bytes).unwrap();
            file.finish().unwrap()
        };
        let (a, b) = (put("my demo.mov", b"one"), put("my demo.mov", b"two"));
        assert_ne!(a, b);
        for (path, bytes) in [(&a, b"one"), (&b, b"two")] {
            assert!(path.ends_with("my demo.mov"));
            assert_eq!(fs::read(path).unwrap(), bytes);
            let id = incoming_id(&paths.data_dir, path.to_str().unwrap()).unwrap();
            assert_eq!(path.parent().unwrap(), texts.join(id));
        }
        // Hostile names stay in there too.
        for name in [
            "../../../etc/passwd",
            "..",
            "/",
            "",
            "a/../..",
            "x\n[Image]",
        ] {
            let path = put(name, b"x");
            assert_eq!(path.parent().unwrap().parent().unwrap(), texts, "{name:?}");
            assert!(fs::symlink_metadata(&path).unwrap().is_file());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&a), 0o600);
            assert_eq!(mode(a.parent().unwrap()), 0o700);
        }
        for path in ["/etc/passwd", "/x/pastes/a/b", "relative"] {
            assert_eq!(incoming_id(&paths.data_dir, path), None);
        }
    }

    #[test]
    fn a_file_that_never_got_whole_leaves_nothing() {
        let home = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse("dev-x").unwrap(), home.path(), 501);
        let texts = texts_dir(&paths.data_dir);
        let mut file = Incoming::new(&paths, "demo.mov").unwrap();
        file.write_all(b"half").unwrap();
        assert_eq!(names(&texts).len(), 1);
        // One being written survives others' sweeps.
        sweep_partial(&texts);
        assert_eq!(names(&texts).len(), 1);
        drop(file);
        assert_eq!(names(&texts), [""; 0]);

        // So does one whose writer was killed, in time.
        let mut file = Incoming::new(&paths, "demo.mov").unwrap();
        file.write_all(b"half").unwrap();
        let old = SystemTime::now() - PARTIAL_KEPT * 2;
        file.open().unwrap().set_modified(old).unwrap();
        let partial = file.partial.clone();
        std::mem::forget(file);
        fs::File::open(&partial).unwrap().set_modified(old).unwrap();
        sweep_partial(&texts);
        assert_eq!(names(&texts), [""; 0]);
    }

    #[test]
    fn names_are_made_safe_and_otherwise_kept() {
        for name in [
            "demo.mov",
            "Näyttö 1 (2).mov",
            ".env",
            "a:b",
            "it's \"x\".pdf",
        ] {
            assert_eq!(safe_name(name), name);
        }
        for (name, safe) in [
            ("a/b/c.txt", "c.txt"),
            ("a\\b.txt", "a_b.txt"),
            ("a\nb\r.txt", "a_b_.txt"),
            ("x\u{202e}vom.exe", "x_vom.exe"),
            ("a\0b", "a_b"),
            (" . ", "file"),
            ("..", "file"),
        ] {
            assert_eq!(safe_name(name), safe, "{name:?}");
        }
        let long = safe_name(&format!("{}.mov", "é".repeat(300)));
        assert!(
            long.len() <= MAX_FILE_NAME && long.ends_with("é.mov"),
            "{long}"
        );
        assert!(safe_name(&"x".repeat(999)).len() <= MAX_FILE_NAME);
    }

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
