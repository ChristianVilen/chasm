//! Moving files to the Trash as the freedesktop.org Trash specification
//! lays it out, so file managers list them and can restore them.
//!
//! A file on the same filesystem as the home trash
//! (`$XDG_DATA_HOME/Trash`) goes there. Any other goes to its mount's
//! `.Trash/$uid` when the administrator set up a sticky, non-symlink
//! `.Trash` and that directory is the user's, else to `.Trash-$uid`. Each
//! trashed file gets an `info/NAME.trashinfo` with its original path and
//! deletion time, created before the file moves so a unique name is
//! claimed atomically.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Moves `path`, which exists, to the Trash of its filesystem.
pub(crate) fn trash(path: &Path) -> Result<(), String> {
    let fail = |e: io::Error| format!("{}: {e}", path.display());
    let path = std::path::absolute(path).map_err(fail)?;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(format!("{}: can't move this to the Trash", path.display()));
    };
    // Through its real directories, so a linked directory on the way
    // doesn't hide where its mount starts.
    let parent = fs::canonicalize(parent).map_err(fail)?;
    let path = parent.join(name);
    let parent = parent.as_path();
    let dev = parent.metadata().map_err(fail)?.dev();
    let (trash, topdir) = match home_trash() {
        Some(home) if dev_of(&home) == Some(dev) => (home, None),
        _ => {
            let top = topdir(parent, dev);
            // SAFETY: getuid has no preconditions.
            let uid = unsafe { libc::getuid() };
            (top_trash(&top, uid).map_err(fail)?, Some(top))
        }
    };
    let files = trash.join("files");
    let info = trash.join("info");
    for dir in [&trash, &files, &info] {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(fail)?;
    }
    // The spec lets a topdir trash record paths relative to the topdir, so
    // the entries survive the disk being mounted elsewhere.
    let recorded = match &topdir {
        Some(top) => path.strip_prefix(top).unwrap_or(&path),
        None => &path,
    };
    let contents = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        escape(recorded),
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"),
    );
    let name = name.to_string_lossy();
    for n in 1.. {
        let entry = match n {
            1 => name.to_string(),
            n => numbered(&name, n),
        };
        let info_file = info.join(format!("{entry}.trashinfo"));
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&info_file)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(fail(e)),
        };
        let to = files.join(&entry);
        if to.symlink_metadata().is_ok() {
            // An entry without its info file; leave it be.
            drop(file);
            let _ = fs::remove_file(&info_file);
            continue;
        }
        let moved = file
            .write_all(contents.as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&path, &to));
        if let Err(e) = moved {
            let _ = fs::remove_file(&info_file);
            return Err(fail(e));
        }
        return Ok(());
    }
    unreachable!("names run out")
}

/// `$XDG_DATA_HOME/Trash`, or `~/.local/share/Trash`, created when
/// missing.
fn home_trash() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .or_else(|| {
            let home = PathBuf::from(std::env::var_os("HOME")?);
            Some(home.join(".local/share"))
        })?;
    let trash = data.join("Trash");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&trash)
        .ok()?;
    Some(trash)
}

fn dev_of(path: &Path) -> Option<u64> {
    path.metadata().ok().map(|m| m.dev())
}

/// The mount point holding `dir`, whose device is `dev`: its highest
/// ancestor on the same device.
fn topdir(dir: &Path, dev: u64) -> PathBuf {
    let mut top = dir;
    while let Some(up) = top.parent() {
        if dev_of(up) != Some(dev) {
            break;
        }
        top = up;
    }
    top.to_path_buf()
}

/// The trash of the user on the filesystem mounted at `top`.
fn top_trash(top: &Path, uid: u32) -> io::Result<PathBuf> {
    let shared = top.join(".Trash");
    let sticky = (shared.symlink_metadata()).is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0);
    if sticky {
        let mine = shared.join(uid.to_string());
        let ok = DirBuilder::new().mode(0o700).create(&mine);
        let usable = match ok {
            Ok(()) => true,
            // Anyone can make it in the sticky `.Trash`.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => mine
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.uid() == uid),
            Err(_) => false,
        };
        if usable {
            return Ok(mine);
        }
    }
    let own = top.join(format!(".Trash-{uid}"));
    match DirBuilder::new().mode(0o700).create(&own) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let m = own.symlink_metadata()?;
            if !m.is_dir() || m.uid() != uid {
                return Err(io::Error::other(format!(
                    "{} isn't a trash directory of yours",
                    own.display()
                )));
            }
        }
        Err(e) => return Err(e),
    }
    Ok(own)
}

/// `name` with ` n` inserted before its extension, as `notes 2.md`.
fn numbered(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} {n}.{ext}"),
        _ => format!("{name} {n}"),
    }
}

/// `path` percent-encoded as a URL path, as `.trashinfo` files hold them.
fn escape(path: &Path) -> String {
    let mut out = String::new();
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_paths_as_urls() {
        assert_eq!(
            escape(Path::new("/home/a b/ä%.jsonl")),
            "/home/a%20b/%C3%A4%25.jsonl"
        );
    }

    #[test]
    fn numbers_before_the_extension() {
        assert_eq!(numbered("s.jsonl", 2), "s 2.jsonl");
        assert_eq!(numbered("dir", 3), "dir 3");
        assert_eq!(numbered(".hidden", 2), ".hidden 2");
    }

    #[test]
    fn trashes_into_the_home_trash_with_info() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let trash_dir = data.join("Trash");
        fs::create_dir_all(&trash_dir).unwrap();
        // The same filesystem as the trash, so it goes to the home trash.
        let victim = tmp.path().join("a b.jsonl");
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
        for body in ["one", "two"] {
            fs::write(&victim, body).unwrap();
            trash(&victim).unwrap();
            assert!(!victim.exists());
        }
        let files = trash_dir.join("files");
        assert_eq!(fs::read_to_string(files.join("a b.jsonl")).unwrap(), "one");
        assert_eq!(
            fs::read_to_string(files.join("a b 2.jsonl")).unwrap(),
            "two"
        );
        let info = fs::read_to_string(trash_dir.join("info/a b 2.jsonl.trashinfo")).unwrap();
        let expected = format!("Path={}\n", escape(&victim));
        assert!(info.starts_with("[Trash Info]\n"), "{info}");
        assert!(info.contains(&expected), "{info}");
        assert!(info.contains("DeletionDate="), "{info}");
    }

    #[test]
    fn a_name_taken_in_files_leaves_no_info_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let trash_dir = data.join("Trash");
        fs::create_dir_all(trash_dir.join("files/s.jsonl")).unwrap();
        let victim = tmp.path().join("s.jsonl");
        fs::write(&victim, "one").unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
        trash(&victim).unwrap();
        assert_eq!(
            fs::read_to_string(trash_dir.join("files/s 2.jsonl")).unwrap(),
            "one"
        );
        assert!(trash_dir.join("info/s 2.jsonl.trashinfo").is_file());
        assert!(!trash_dir.join("info/s.jsonl.trashinfo").exists());
    }

    #[test]
    fn a_shared_trash_entry_of_another_owner_is_not_used() {
        use std::os::unix::fs::PermissionsExt;
        let top = tempfile::tempdir().unwrap();
        let shared = top.path().join(".Trash");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        // SAFETY: getuid has no preconditions.
        let mine = unsafe { libc::getuid() };
        assert_eq!(
            top_trash(top.path(), mine).unwrap(),
            shared.join(mine.to_string())
        );
        // Anyone may make a directory in the sticky .Trash, named after
        // another user: that user's files must not go there.
        let other = mine + 1;
        fs::create_dir(shared.join(other.to_string())).unwrap();
        assert_eq!(
            top_trash(top.path(), other).unwrap(),
            top.path().join(format!(".Trash-{other}"))
        );
    }

    #[test]
    fn a_file_reached_through_a_link_goes_to_its_mounts_trash() {
        // Needs a filesystem other than the temporary directory's.
        let shm = Path::new("/dev/shm");
        let tmp = tempfile::tempdir().unwrap();
        if dev_of(shm).is_none() || dev_of(shm) == dev_of(tmp.path()) {
            return;
        }
        let other = tempfile::tempdir_in(shm).unwrap();
        let real = other.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("s.jsonl"), "one").unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("XDG_DATA_HOME", tmp.path().join("data")) };
        trash(&link.join("s.jsonl")).unwrap();
        assert!(!real.join("s.jsonl").exists());
        // SAFETY: getuid has no preconditions.
        let trash_dir = top_trash(shm, unsafe { libc::getuid() }).unwrap();
        assert!(
            !real
                .join(format!(".Trash-{}", unsafe { libc::getuid() }))
                .exists()
        );
        let entry = (1..)
            .map(|n| match n {
                1 => "s.jsonl".to_owned(),
                n => numbered("s.jsonl", n),
            })
            .find(|e| {
                fs::read_to_string(trash_dir.join("info").join(format!("{e}.trashinfo"))).is_ok_and(
                    |i| i.contains(&escape(&real.strip_prefix(shm).unwrap().join("s.jsonl"))),
                )
            })
            .unwrap();
        assert_eq!(
            fs::read_to_string(trash_dir.join("files").join(&entry)).unwrap(),
            "one"
        );
        fs::remove_file(trash_dir.join("files").join(&entry)).unwrap();
        fs::remove_file(trash_dir.join("info").join(format!("{entry}.trashinfo"))).unwrap();
    }
}
