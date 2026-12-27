//! Making a clone a simulator of its own.
//!
//! `simctl clone` copies a simulator's files as they are, and many of them
//! hold absolute paths into the simulator they came from. Processes of the
//! clone follow those: they ran apps from the base, wrote their logs to
//! it, mapped its wallpaper and deleted its settings records. So before a
//! clone boots for the first time, [`detach`]
//!
//! - deletes stores the system builds anew ([`REBUILT`]). They are databases,
//!   where a path can't be replaced safely.
//! - points symbolic links at the clone.
//! - replaces the base's ID by the clone's in property lists and JSON. Both
//!   are as long, so binary property lists stay valid.
//!
//! What still names the base is text nobody follows: the system's log and
//! its string tables, and a history of delivered assets.
//!
//! [`strays`] and [`open_strays`] look at the result, once it runs. For what
//! neither knows of, [`seal`] closes a base's files to everyone while it
//! isn't being cloned.
//!
//! The approach and most of [`REBUILT`] come from SimSlim's `clone.go`
//! (<https://github.com/MobAI-App/simslim>), under the licence in
//! `LICENSE-simslim` beside this file.

use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

use memchr::memmem;

use super::simctl::is_id;

/// Stores that name their simulator's path and that the system builds anew,
/// in `data`: directories to empty, and files with whatever follows their
/// name, such as `-wal`.
const REBUILT: &[&str] = &[
    // Where apps and their data are.
    "var/db/lsd/com.apple.LaunchServices-",
    "Library/FrontBoard/applicationState.db",
    "Library/Caches/CloudKit/",
    "Library/Spotlight/",
    "Library/chronod/replicator/",
    "Library/com.apple.nsurlsessiond/",
    "Library/replicatord/",
];

/// The largest property list or JSON file looked into.
const LARGEST: u64 = 64 << 20;

/// Has the simulator at `home`, a clone that never booted, name itself
/// wherever it named `from`, the ID of the one it was cloned from.
pub(super) fn detach(home: &Path, from: &str) -> io::Result<()> {
    let to = home.file_name().unwrap_or_default().to_string_lossy();
    if from.len() != to.len() || from == to {
        return Err(io::Error::other(format!("{to} is no clone of {from}")));
    }
    let data = home.join("data");
    for store in REBUILT {
        forget(&data, store)?;
    }
    walk(home, &mut |path, kind| {
        if kind.is_symlink() {
            relink(path, from, &to)
        } else if kind.is_file() {
            rewrite(path, from, &to)
        } else {
            Ok(())
        }
    })
}

fn forget(data: &Path, store: &str) -> io::Result<()> {
    let (dir, prefix) = store.rsplit_once('/').expect("a path in data");
    let entries = match fs::read_dir(data.join(dir)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        if !entry.file_name().as_bytes().starts_with(prefix.as_bytes()) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Calls `f` with everything below `dir`, following no link. What vanishes
/// meanwhile is passed over.
fn walk(dir: &Path, f: &mut dyn FnMut(&Path, fs::FileType) -> io::Result<()>) -> io::Result<()> {
    let gone = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if gone(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let done = entry.file_type().and_then(|kind| {
            f(&path, kind)?;
            if kind.is_dir() {
                walk(&path, f)
            } else {
                Ok(())
            }
        });
        match done {
            Err(e) if gone(&e) => {}
            done => done?,
        }
    }
    Ok(())
}

fn replaced(bytes: &[u8], from: &str, to: &str) -> Option<Vec<u8>> {
    let mut new = None;
    for at in memmem::find_iter(bytes, from.as_bytes()) {
        let new = new.get_or_insert_with(|| bytes.to_vec());
        new[at..at + to.len()].copy_from_slice(to.as_bytes());
    }
    new
}

fn relink(link: &Path, from: &str, to: &str) -> io::Result<()> {
    let target = fs::read_link(link)?;
    let Some(target) = replaced(target.as_os_str().as_bytes(), from, to) else {
        return Ok(());
    };
    fs::remove_file(link)?;
    symlink(OsStr::from_bytes(&target), link)
}

fn rewrite(path: &Path, from: &str, to: &str) -> io::Result<()> {
    let mut file = match fs::File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
        file => file?,
    };
    let about = file.metadata()?;
    if about.len() > LARGEST {
        return Ok(());
    }
    let mut bytes = vec![0; 8];
    let n = file.read(&mut bytes)?;
    bytes.truncate(n);
    let start = bytes.trim_ascii_start();
    let is_text = [&b"bplist"[..], b"<?xml", b"<!DOC", b"<plist", b"{", b"["];
    if !is_text.iter().any(|t| start.starts_with(t)) {
        return Ok(());
    }
    file.read_to_end(&mut bytes)?;
    let Some(new) = replaced(&bytes, from, to) else {
        return Ok(());
    };
    // Not in place: the file may be read-only.
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(path))?;
    file.write_all(&new)?;
    fs::set_permissions(file.path(), about.permissions())?;
    file.persist(path).map(drop).map_err(|e| e.error)
}

/// Where the simulators of a set keep things: each in a directory of its
/// own, named by its ID, in each of these.
pub(super) struct Homes(Vec<PathBuf>);

impl Homes {
    /// Of the set at `set`, with the logs that are in the user's `home`.
    pub fn new(set: &Path, home: Option<&Path>) -> Self {
        let mut all = vec![set.to_owned()];
        all.extend(fs::canonicalize(set));
        all.extend(home.map(|h| h.join("Library/Logs/CoreSimulator")));
        Self(all)
    }

    /// Whether `path` is in a simulator other than `own`. Files lie next to
    /// the simulators.
    fn is_strange(&self, path: &Path, own: &str) -> bool {
        self.0.iter().any(|homes| {
            let first = (path.strip_prefix(homes).ok()).and_then(|p| p.components().next());
            matches!(first, Some(Component::Normal(id)) if id != own && id.to_str().is_some_and(is_id))
        })
    }
}

/// The symbolic links of the simulator at `home` that lead into another.
pub(super) fn strays(home: &Path, homes: &Homes) -> io::Result<Vec<PathBuf>> {
    let own = home.file_name().unwrap_or_default().to_string_lossy();
    let mut found = Vec::new();
    walk(home, &mut |path, kind| {
        if kind.is_symlink() {
            // Relative to the link's directory, unless absolute.
            let target = path.parent().unwrap_or(path).join(fs::read_link(path)?);
            if homes.is_strange(&plain(&target), &own) {
                found.push(target);
            }
        }
        Ok(())
    })?;
    Ok(found)
}

/// `path` with its `..` taken out, whether or not it exists.
fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => drop(plain.pop()),
            Component::CurDir => {}
            part => plain.push(part),
        }
    }
    plain
}

/// The files of other simulators in `lsof`, what `lsof -Fn` printed of the
/// processes of `own`.
pub(super) fn open_strays(lsof: &[u8], own: &str, homes: &Homes) -> Vec<PathBuf> {
    lsof.split(|b| *b == b'\n')
        .filter_map(|line| line.strip_prefix(b"n"))
        .map(|path| Path::new(OsStr::from_bytes(path)))
        .filter(|path| homes.is_strange(path, own))
        .map(Path::to_owned)
        .collect()
}

/// Closes the files of the simulator at `home` to every process, or opens
/// them again. `simctl` lists a sealed simulator but can't clone it.
pub(super) fn seal(home: &Path, sealed: bool) -> io::Result<()> {
    let mode = if sealed { 0o000 } else { 0o755 };
    match fs::set_permissions(home.join("data"), Permissions::from_mode(mode)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    const BASE: &str = "A50039FC-43F6-4A47-BACB-656FD6F7361D";
    const CLONE: &str = "86385C2E-957D-477B-A749-391079DFB109";

    /// A device set with a base and a clone, whose files are as `simctl`
    /// leaves them.
    fn set() -> (tempfile::TempDir, PathBuf) {
        let set = tempfile::tempdir().unwrap();
        let home = set.path().join(CLONE);
        for dir in ["Library/Preferences", "Library/FrontBoard", "var/db/lsd"] {
            fs::create_dir_all(home.join("data").join(dir)).unwrap();
            fs::create_dir_all(set.path().join(BASE).join("data").join(dir)).unwrap();
        }
        (set, home)
    }

    #[test]
    fn a_detached_clone_names_only_itself() {
        let (set, home) = set();
        let data = home.join("data");
        let base = set.path().join(BASE);
        let names = |id: &str| format!("{{\"at\":\"\\/set\\/{id}\\/data\"}}");
        let json = data.join("Library/a.json");
        fs::write(&json, names(BASE)).unwrap();
        fs::set_permissions(&json, Permissions::from_mode(0o444)).unwrap();
        let plist = data.join("Library/Preferences/b");
        fs::write(&plist, format!("bplist00\x01{BASE}\x02{BASE}")).unwrap();
        // Not one to change.
        let log = data.join("Library/c.log");
        fs::write(&log, format!("at {BASE}")).unwrap();
        let store = data.join("var/db/lsd/com.apple.LaunchServices-1.csstore");
        fs::write(&store, BASE).unwrap();
        let kept = data.join("var/db/lsd/other");
        fs::write(&kept, "").unwrap();
        let wal = data.join("Library/FrontBoard/applicationState.db-wal");
        fs::write(&wal, BASE).unwrap();
        let link = data.join("Library/Logs");
        symlink(base.join("data/Library"), &link).unwrap();
        let near = data.join("Library/near");
        symlink("Preferences", &near).unwrap();

        let homes = Homes::new(set.path(), None);
        assert_eq!(strays(&home, &homes).unwrap().len(), 1);
        detach(&home, BASE).unwrap();
        assert_eq!(strays(&home, &homes).unwrap(), [""; 0].map(PathBuf::from));

        assert_eq!(fs::read_to_string(&json).unwrap(), names(CLONE));
        assert_eq!(
            fs::metadata(&json).unwrap().permissions().mode() & 0o777,
            0o444
        );
        assert_eq!(
            fs::read_to_string(&plist).unwrap(),
            format!("bplist00\x01{CLONE}\x02{CLONE}")
        );
        assert!(fs::read_to_string(&log).unwrap().contains(BASE));
        assert!(!store.exists() && !wal.exists() && kept.exists());
        assert_eq!(fs::read_link(&link).unwrap(), home.join("data/Library"));
        assert_eq!(fs::read_link(&near).unwrap(), Path::new("Preferences"));
    }

    #[test]
    fn a_link_out_of_the_clone_is_found_however_it_is_written() {
        let (set, home) = set();
        let homes = Homes::new(set.path(), Some(Path::new("/Users/u")));
        let link = |target: &str| {
            let at = home.join("data/link");
            let _ = fs::remove_file(&at);
            symlink(target, &at).unwrap();
            strays(&home, &homes).unwrap().len()
        };
        assert_eq!(link(&format!("../../{BASE}/data")), 1);
        assert_eq!(
            link(&format!("/Users/u/Library/Logs/CoreSimulator/{BASE}")),
            1
        );
        assert_eq!(
            link(&format!("/Users/u/Library/Logs/CoreSimulator/{CLONE}")),
            0
        );
        assert_eq!(link(&format!("../../{CLONE}/data")), 0);
        assert_eq!(link("../../device_set.plist"), 0);
        assert_eq!(link("/usr/lib"), 0);
    }

    #[test]
    fn open_files_of_another_simulator_are_found() {
        let homes = Homes::new(Path::new("/set"), Some(Path::new("/Users/u")));
        let lsof = format!(
            "p12\nn/set/{CLONE}/data/a\nn/set/{BASE}/data/b c\nn/dev/null\n\
             n/Users/u/Library/Logs/CoreSimulator/{BASE}/d.log\n"
        );
        assert_eq!(open_strays(lsof.as_bytes(), CLONE, &homes).len(), 2);
    }

    #[test]
    fn a_sealed_base_can_be_neither_read_nor_written() {
        let (set, _) = set();
        let base = set.path().join(BASE);
        fs::write(base.join("data/a"), "a").unwrap();
        seal(&base, true).unwrap();
        // Root reads everything.
        if fs::metadata(&base).unwrap().uid() != 0 {
            assert!(fs::read(base.join("data/a")).is_err());
            assert!(fs::write(base.join("data/b"), "b").is_err());
        }
        seal(&base, false).unwrap();
        assert!(fs::read(base.join("data/a")).is_ok());
        seal(Path::new("/no such"), true).unwrap();
    }
}
