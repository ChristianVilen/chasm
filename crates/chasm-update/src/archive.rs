//! Extracting a release archive: a gzipped tar holding one directory,
//! `Chasm.app/` on macOS and `chasm-linux/` on Linux, of plain directories
//! and regular files.
//!
//! The archive's checksum is verified before it is opened, but extraction
//! still trusts nothing: an entry outside the root, with an absolute path
//! or `..`, a link, a device or a FIFO fails the whole extraction, as do
//! repeated paths and archives past [`MAX_ENTRIES`] or [`MAX_BYTES`]. On
//! macOS the code signature of a non-Mach-O executable lives in its
//! `com.apple.cs.*` extended attributes, which bsdtar stores as PAX
//! records; those, and no other attributes, are restored.

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::read::GzDecoder;

use crate::error::{Error, Result};

pub const MAX_ENTRIES: usize = 20_000;
pub const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

fn invalid(why: impl std::fmt::Display) -> Error {
    Error::Verification(format!("unexpected release archive: {why}"))
}

/// Extracts `archive` into `dest`, an existing empty directory, and
/// returns `dest/root`.
pub fn extract(archive: &Path, dest: &Path, root: &str, cancel: &AtomicBool) -> Result<PathBuf> {
    let file = fs::File::open(archive).map_err(Error::at("open", archive))?;
    extract_from(file, dest, root, cancel)
}

pub(crate) fn extract_from(
    reader: impl Read,
    dest: &Path,
    root: &str,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    let mut archive = tar::Archive::new(GzDecoder::new(reader));
    let mut entries = 0;
    let mut remaining = MAX_BYTES;
    let mut dirs = fs::DirBuilder::new();
    dirs.recursive(true).mode(0o755);
    for entry in archive.entries().map_err(invalid)? {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let mut entry = entry.map_err(invalid)?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() {
            continue;
        }
        entries += 1;
        if entries > MAX_ENTRIES {
            return Err(invalid(format!("more than {MAX_ENTRIES} entries")));
        }
        let raw = entry.path().map_err(invalid)?.into_owned();
        let relative = entry_path(&raw, root)?;
        let path = dest.join(&relative);
        if kind.is_dir() {
            dirs.create(&path).map_err(Error::at("create", &path))?;
            continue;
        }
        if !(kind.is_file() || kind == tar::EntryType::Continuous) {
            return Err(invalid(format!(
                "{} is a {kind:?}, not a file or directory",
                raw.display()
            )));
        }
        if relative.components().count() < 2 {
            return Err(invalid(format!("{} is not a directory", raw.display())));
        }
        let size = entry.size();
        remaining = remaining
            .checked_sub(size)
            .ok_or_else(|| invalid(format!("more than {MAX_BYTES} bytes")))?;
        let executable = entry.header().mode().map_err(invalid)? & 0o111 != 0;
        let attributes = code_signature_attributes(&mut entry)?;
        if let Some(parent) = path.parent() {
            dirs.create(parent).map_err(Error::at("create", parent))?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(if executable { 0o755 } else { 0o644 })
            .open(&path)
            .map_err(|e| match e.kind() {
                io::ErrorKind::AlreadyExists => invalid(format!("{} repeats", raw.display())),
                _ => Error::at("create", &path)(e),
            })?;
        let copied = io::copy(&mut (&mut entry).take(size), &mut file)
            .map_err(|e| invalid(format!("reading {}: {e}", raw.display())))?;
        if copied != size {
            return Err(invalid(format!("{} is truncated", raw.display())));
        }
        file.sync_all().map_err(Error::at("write", &path))?;
        for (name, value) in attributes {
            set_attribute(&path, &name, &value)?;
        }
    }
    let root = dest.join(root);
    if !root.is_dir() {
        return Err(invalid(format!("no {} directory", root.display())));
    }
    Ok(root)
}

/// `raw` relative to the extraction directory: plain components under
/// `root`, a leading `./` allowed.
fn entry_path(raw: &Path, root: &str) -> Result<PathBuf> {
    let mut components = raw.components().peekable();
    if components.peek() == Some(&Component::CurDir) {
        components.next();
    }
    let mut path = PathBuf::new();
    for component in components {
        match component {
            Component::Normal(name) => path.push(name),
            _ => return Err(invalid(format!("{} leaves the archive", raw.display()))),
        }
    }
    if path.components().next() != Some(Component::Normal(root.as_ref())) {
        return Err(invalid(format!("{} is outside {root}/", raw.display())));
    }
    Ok(path)
}

/// The prefix bsdtar gives an extended attribute's PAX record, with the
/// value as is.
const XATTR_PREFIX: &str = "SCHILY.xattr.";
/// The extended attributes that hold a code signature.
const CODE_SIGNATURE_ATTRIBUTES: &str = "com.apple.cs.";

fn code_signature_attributes<R: Read>(
    entry: &mut tar::Entry<'_, R>,
) -> Result<Vec<(String, Vec<u8>)>> {
    let mut attributes = Vec::new();
    let Some(extensions) = entry.pax_extensions().map_err(invalid)? else {
        return Ok(attributes);
    };
    for extension in extensions {
        let extension = extension.map_err(invalid)?;
        let Ok(key) = extension.key() else { continue };
        if let Some(name) = key.strip_prefix(XATTR_PREFIX)
            && name.starts_with(CODE_SIGNATURE_ATTRIBUTES)
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
        {
            attributes.push((name.to_owned(), extension.value_bytes().to_vec()));
        }
    }
    Ok(attributes)
}

#[cfg(target_os = "macos")]
fn set_attribute(path: &Path, name: &str, value: &[u8]) -> Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(invalid)?;
    let c_name = CString::new(name).map_err(invalid)?;
    // SAFETY: both strings are NUL-terminated and outlive the call, and
    // `value` is valid for `value.len()` bytes.
    let status = unsafe {
        libc::setxattr(
            c_path.as_ptr(),
            c_name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if status != 0 {
        return Err(Error::at(&format!("set {name} on"), path)(
            io::Error::last_os_error(),
        ));
    }
    Ok(())
}

/// Code signatures in extended attributes are macOS's alone.
#[cfg(not(target_os = "macos"))]
fn set_attribute(_path: &Path, _name: &str, _value: &[u8]) -> Result<()> {
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) enum Item<'a> {
        Dir(&'a str),
        File(&'a str, &'a [u8], u32),
        Symlink(&'a str, &'a str),
        HardLink(&'a str, &'a str),
        Fifo(&'a str),
        /// A file whose header path is written raw, bypassing the tar
        /// crate's own checks.
        RawPath(&'a str, &'a [u8]),
    }

    /// A tar.gz of `items`, in order.
    pub(crate) fn tar_gz(items: &[Item<'_>]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for item in items {
            let mut header = tar::Header::new_gnu();
            header.set_mtime(0);
            match *item {
                Item::Dir(path) => {
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_mode(0o755);
                    header.set_size(0);
                    builder.append_data(&mut header, path, io::empty()).unwrap();
                }
                Item::File(path, bytes, mode) => {
                    header.set_mode(mode);
                    header.set_size(bytes.len() as u64);
                    builder.append_data(&mut header, path, bytes).unwrap();
                }
                Item::Symlink(path, target) | Item::HardLink(path, target) => {
                    header.set_entry_type(if matches!(item, Item::Symlink(..)) {
                        tar::EntryType::Symlink
                    } else {
                        tar::EntryType::Link
                    });
                    header.set_size(0);
                    builder.append_link(&mut header, path, target).unwrap();
                }
                Item::Fifo(path) => {
                    header.set_entry_type(tar::EntryType::Fifo);
                    header.set_size(0);
                    builder.append_data(&mut header, path, io::empty()).unwrap();
                }
                Item::RawPath(path, bytes) => {
                    header.set_mode(0o644);
                    header.set_size(bytes.len() as u64);
                    let name = &mut header.as_old_mut().name;
                    name[..path.len()].copy_from_slice(path.as_bytes());
                    header.set_cksum();
                    builder.append(&header, bytes).unwrap();
                }
            }
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn extract_bytes(bytes: &[u8]) -> (tempfile::TempDir, Result<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let result = extract_from(bytes, dir.path(), "Chasm.app", &AtomicBool::new(false));
        (dir, result)
    }

    #[test]
    fn extracts_directories_and_files_with_their_modes() {
        let bytes = tar_gz(&[
            Item::Dir("./Chasm.app/"),
            Item::File("Chasm.app/Contents/MacOS/chasm", b"#!/bin/sh\n", 0o755),
            Item::File("Chasm.app/Contents/Info.plist", b"<plist/>", 0o600),
        ]);
        let (dir, result) = extract_bytes(&bytes);
        let root = result.unwrap();
        assert_eq!(root, dir.path().join("Chasm.app"));
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &str| fs::metadata(root.join(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode("Contents/MacOS/chasm"), 0o755);
        assert_eq!(mode("Contents/Info.plist"), 0o644);
        assert_eq!(
            fs::read(root.join("Contents/Info.plist")).unwrap(),
            b"<plist/>"
        );
    }

    #[test]
    fn rejects_entries_that_could_escape_or_aren_t_plain() {
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("parent", tar_gz(&[Item::RawPath("Chasm.app/../evil", b"x")])),
            ("absolute", tar_gz(&[Item::RawPath("/tmp/evil", b"x")])),
            ("other root", tar_gz(&[Item::File("other/x", b"x", 0o644)])),
            (
                "file as root",
                tar_gz(&[Item::File("Chasm.app", b"x", 0o644)]),
            ),
            (
                "symlink",
                tar_gz(&[Item::Dir("Chasm.app/"), Item::Symlink("Chasm.app/l", "/etc")]),
            ),
            (
                "hard link",
                tar_gz(&[
                    Item::File("Chasm.app/a", b"x", 0o644),
                    Item::HardLink("Chasm.app/b", "Chasm.app/a"),
                ]),
            ),
            ("fifo", tar_gz(&[Item::Fifo("Chasm.app/f")])),
            (
                "repeat",
                tar_gz(&[
                    Item::File("Chasm.app/a", b"x", 0o644),
                    Item::File("Chasm.app/a", b"y", 0o644),
                ]),
            ),
            ("empty", tar_gz(&[])),
            ("not gzip", b"plain text".to_vec()),
        ];
        for (what, bytes) in cases {
            let (dir, result) = extract_bytes(&bytes);
            assert!(
                matches!(result, Err(Error::Verification(_))),
                "{what}: {result:?}"
            );
            assert!(!dir.path().parent().unwrap().join("evil").exists());
        }
    }

    #[test]
    fn a_truncated_archive_fails() {
        let bytes = tar_gz(&[Item::File("Chasm.app/a", &[7; 100_000], 0o644)]);
        let (_dir, result) = extract_bytes(&bytes[..bytes.len() / 2]);
        assert!(matches!(result, Err(Error::Verification(_))), "{result:?}");
    }
}
