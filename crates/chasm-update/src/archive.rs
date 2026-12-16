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
#[cfg(unix)]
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
    dirs.recursive(true);
    #[cfg(unix)]
    dirs.mode(0o755);
    // Raw entries, because the tar crate splits PAX records at newlines,
    // which binary attribute values contain.
    let mut extensions: Option<Extensions> = None;
    for entry in archive.entries().map_err(invalid)?.raw(true) {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let mut entry = entry.map_err(invalid)?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() {
            continue;
        }
        if kind.is_pax_local_extensions() {
            if extensions.is_some() {
                return Err(invalid("two PAX headers for one entry"));
            }
            extensions = Some(Extensions::read(&mut entry)?);
            continue;
        }
        entries += 1;
        if entries > MAX_ENTRIES {
            return Err(invalid(format!("more than {MAX_ENTRIES} entries")));
        }
        if kind.is_gnu_longname() || kind.is_gnu_longlink() {
            return Err(invalid(format!("unsupported {kind:?} entry")));
        }
        let extensions = extensions.take().unwrap_or_default();
        let raw = match extensions.path {
            Some(path) => path,
            None => entry.path().map_err(invalid)?.into_owned(),
        };
        let relative = entry_path(&raw, root)?;
        let path = dest.join(&relative);
        if kind.is_dir() {
            dirs.create(&path)
                .map_err(|e| create_error(e, &raw, &path))?;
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
        if extensions.size.is_some_and(|pax| pax != size) {
            return Err(invalid(format!("{} has two sizes", raw.display())));
        }
        remaining = remaining
            .checked_sub(size)
            .ok_or_else(|| invalid(format!("more than {MAX_BYTES} bytes")))?;
        #[cfg(unix)]
        let executable = entry.header().mode().map_err(invalid)? & 0o111 != 0;
        if let Some(parent) = path.parent() {
            dirs.create(parent)
                .map_err(|e| create_error(e, &raw, parent))?;
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(if executable { 0o755 } else { 0o644 });
        let mut file = options
            .open(&path)
            .map_err(|e| create_error(e, &raw, &path))?;
        let copied = io::copy(&mut (&mut entry).take(size), &mut file)
            .map_err(|e| invalid(format!("reading {}: {e}", raw.display())))?;
        if copied != size {
            return Err(invalid(format!("{} is truncated", raw.display())));
        }
        file.sync_all().map_err(Error::at("write", &path))?;
        for (name, value) in extensions.attributes {
            set_attribute(&path, &name, &value)?;
        }
    }
    let root = dest.join(root);
    if !root.is_dir() {
        return Err(invalid(format!("no {} directory", root.display())));
    }
    Ok(root)
}

/// Creating `path` for the entry `raw` failed: because of an earlier
/// entry in the way, the archive's fault, or of the disk.
fn create_error(error: io::Error, raw: &Path, path: &Path) -> Error {
    match error.kind() {
        io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory => invalid(format!(
            "{} repeats or lies under an earlier file",
            raw.display()
        )),
        _ => Error::at("create", path)(error),
    }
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
            Component::Normal(name) => {
                #[cfg(windows)]
                {
                    let part = name.to_string_lossy();
                    let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
                    if part.contains(':')
                        || part.ends_with([' ', '.'])
                        || matches!(stem.as_str(), "AUX" | "NUL" | "CON" | "PRN")
                        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                            && stem.len() == 4
                            && stem.as_bytes()[3].is_ascii_digit())
                    {
                        return Err(invalid(format!("invalid Windows path {}", raw.display())));
                    }
                }
                path.push(name);
            }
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

/// The most PAX header bytes one entry may have.
const MAX_EXTENSION_BYTES: u64 = 1024 * 1024;

/// What an entry's PAX header says about it.
#[derive(Default)]
struct Extensions {
    path: Option<PathBuf>,
    size: Option<u64>,
    /// The code signature attributes, by name.
    attributes: Vec<(String, Vec<u8>)>,
}

impl Extensions {
    fn read(entry: &mut impl Read) -> Result<Self> {
        let mut data = Vec::new();
        entry
            .take(MAX_EXTENSION_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(invalid)?;
        if data.len() as u64 > MAX_EXTENSION_BYTES {
            return Err(invalid("PAX header too large"));
        }
        let mut extensions = Self::default();
        for (key, value) in pax_records(&data)? {
            match key {
                "path" => {
                    #[cfg(unix)]
                    let path = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(value);
                    #[cfg(windows)]
                    let path = std::str::from_utf8(value).map_err(invalid)?;
                    extensions.path = Some(PathBuf::from(path));
                }
                "size" => {
                    let size = std::str::from_utf8(value)
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .ok_or_else(|| invalid("PAX size is not a number"))?;
                    extensions.size = Some(size);
                }
                _ => {
                    if let Some(name) = key.strip_prefix(XATTR_PREFIX)
                        && name.starts_with(CODE_SIGNATURE_ATTRIBUTES)
                        // Developer ID signing adds CodeRequirements-1.
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
                    {
                        extensions
                            .attributes
                            .push((name.to_owned(), value.to_vec()));
                    }
                }
            }
        }
        Ok(extensions)
    }
}

/// The `(key, value)` pairs of PAX records, each `"<length> <key>=<value>\n"`
/// with `<length>` counting the whole record, so values may hold any byte.
fn pax_records(mut data: &[u8]) -> Result<Vec<(&str, &[u8])>> {
    let malformed = || invalid("malformed PAX record");
    let mut records = Vec::new();
    while !data.is_empty() {
        let space = data.iter().position(|&b| b == b' ').ok_or_else(malformed)?;
        let length: usize = std::str::from_utf8(&data[..space])
            .ok()
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|digits| digits.parse().ok())
            .ok_or_else(malformed)?;
        if length <= space + 1 || length > data.len() || data[length - 1] != b'\n' {
            return Err(malformed());
        }
        let record = &data[space + 1..length - 1];
        let equals = record
            .iter()
            .position(|&b| b == b'=')
            .ok_or_else(malformed)?;
        let key = std::str::from_utf8(&record[..equals]).map_err(|_| malformed())?;
        records.push((key, &record[equals + 1..]));
        data = &data[length..];
    }
    Ok(records)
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
        /// A PAX header for the next item, of `(key, value)` records.
        Pax(&'a [(&'a str, &'a [u8])]),
    }

    /// PAX records, each prefixed with its length.
    fn pax(records: &[(&str, &[u8])]) -> Vec<u8> {
        let mut data = Vec::new();
        for (key, value) in records {
            let body = key.len() + value.len() + 3;
            let mut length = body + 1;
            while body + length.to_string().len() != length {
                length += 1;
            }
            data.extend_from_slice(format!("{length} {key}=").as_bytes());
            data.extend_from_slice(value);
            data.push(b'\n');
        }
        data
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
                Item::Pax(records) => {
                    let data = pax(records);
                    let mut header = tar::Header::new_ustar();
                    header.set_entry_type(tar::EntryType::XHeader);
                    header.set_path("PaxHeader").unwrap();
                    header.set_mode(0o644);
                    header.set_size(data.len() as u64);
                    header.set_cksum();
                    builder.append(&header, data.as_slice()).unwrap();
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
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |p: &str| fs::metadata(root.join(p)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode("Contents/MacOS/chasm"), 0o755);
            assert_eq!(mode("Contents/Info.plist"), 0o644);
        }
        assert_eq!(
            fs::read(root.join("Contents/Info.plist")).unwrap(),
            b"<plist/>"
        );
    }

    #[test]
    fn rejects_entries_that_could_escape_or_aren_t_plain() {
        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "parent",
                tar_gz(&[Item::RawPath("Chasm.app/../evil", b"x")]),
            ),
            ("absolute", tar_gz(&[Item::RawPath("/tmp/evil", b"x")])),
            ("other root", tar_gz(&[Item::File("other/x", b"x", 0o644)])),
            (
                "file as root",
                tar_gz(&[Item::File("Chasm.app", b"x", 0o644)]),
            ),
            (
                "symlink",
                tar_gz(&[
                    Item::Dir("Chasm.app/"),
                    Item::Symlink("Chasm.app/l", "/etc"),
                ]),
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
            (
                "file then directory",
                tar_gz(&[
                    Item::File("Chasm.app/a", b"x", 0o644),
                    Item::Dir("Chasm.app/a/"),
                ]),
            ),
            (
                "file under a file",
                tar_gz(&[
                    Item::File("Chasm.app/a", b"x", 0o644),
                    Item::File("Chasm.app/a/b", b"y", 0o644),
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
    fn pax_records_name_files_and_carry_binary_code_signatures() {
        let long = format!("Chasm.app/Contents/Resources/{}", "n".repeat(120));
        let signature: &[u8] = b"\xfa\xde\x0c\x01\n12 path=evil\n\0=\n";
        let bytes = tar_gz(&[
            Item::Pax(&[
                ("SCHILY.xattr.com.apple.cs.CodeSignature", signature),
                ("SCHILY.xattr.com.apple.cs.CodeRequirements-1", b"req"),
                ("LIBARCHIVE.xattr.com.apple.provenance", b"AQIA"),
                ("path", long.as_bytes()),
            ]),
            Item::File("Chasm.app/short", b"long", 0o755),
            Item::Pax(&[("SCHILY.xattr.com.apple.provenance", b"\x01\n")]),
            Item::File("Chasm.app/plain", b"plain", 0o644),
        ]);
        let (_dir, result) = extract_bytes(&bytes);
        let root = result.unwrap();
        let named = root.parent().unwrap().join(&long);
        assert_eq!(fs::read(&named).unwrap(), b"long");
        assert!(!root.join("short").exists());
        assert_eq!(fs::read(root.join("plain")).unwrap(), b"plain");
        #[cfg(target_os = "macos")]
        {
            let attribute = |path: &Path, name: &str| {
                use std::ffi::CString;
                use std::os::unix::ffi::OsStrExt as _;
                let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
                let c_name = CString::new(name).unwrap();
                let mut buf = vec![0u8; 256];
                // SAFETY: both strings are NUL-terminated and `buf` is
                // valid for `buf.len()` bytes.
                let n = unsafe {
                    libc::getxattr(
                        c_path.as_ptr(),
                        c_name.as_ptr(),
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                        0,
                        libc::XATTR_NOFOLLOW,
                    )
                };
                (n >= 0).then(|| buf[..n as usize].to_vec())
            };
            assert_eq!(
                attribute(&named, "com.apple.cs.CodeSignature").as_deref(),
                Some(signature)
            );
            assert_eq!(
                attribute(&named, "com.apple.cs.CodeRequirements-1").as_deref(),
                Some(&b"req"[..])
            );
            // macOS gives new files a provenance of its own; the archive's
            // must not replace it.
            assert_ne!(
                attribute(&root.join("plain"), "com.apple.provenance").as_deref(),
                Some(&b"\x01\n"[..])
            );
        }
    }

    #[test]
    fn malformed_pax_records_fail() {
        let cases: [&[u8]; 4] = [b"8 path=a\n", b"x path=a\n", b"8 patha\n", b"99 path=a\n"];
        for data in cases {
            assert!(
                pax_records(data).is_err(),
                "{:?}",
                String::from_utf8_lossy(data)
            );
        }
        let size = tar_gz(&[
            Item::Pax(&[("size", b"2")]),
            Item::File("Chasm.app/a", b"x", 0o644),
        ]);
        let (_dir, result) = extract_bytes(&size);
        assert!(matches!(result, Err(Error::Verification(_))), "{result:?}");
    }

    #[test]
    fn a_truncated_archive_fails() {
        let bytes = tar_gz(&[Item::File("Chasm.app/a", &[7; 100_000], 0o644)]);
        let (_dir, result) = extract_bytes(&bytes[..bytes.len() / 2]);
        assert!(matches!(result, Err(Error::Verification(_))), "{result:?}");
    }
}
