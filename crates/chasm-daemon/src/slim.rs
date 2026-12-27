//! Making what ended runs left take less disk, in the background, without
//! losing a byte of it.
//!
//! - **Claude transcript copies** ([`crate::claude_jsonl`]) that hold the
//!   same bytes as Claude's own file, or its beginning, become clones of it,
//!   which share its blocks. A run that ends clones its transcript itself;
//!   this is for the copies made before it did.
//!
//! A pass runs on a thread of its own every `retention.prune_every`, one file
//! at a time, resting after each for longer than it took. What it did is kept
//! in `chasm.sqlite`, so it goes on where it was after a restart.
//!
//! # Safety of the files
//!
//! A file is replaced only by one beside it that was synced and then read
//! back equal to it, in one rename. So whatever stops a pass, the old file or
//! the new is there whole, and the next pass clears what was left half made.
//! Claude's own files are only read.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Weak};
use std::thread;
use std::time::Instant;

use chasm_core::os::{ThrottledDisk, clone_file, file_identity};
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;

/// How many times as long as a file took a pass rests after it.
const REST: u32 = 4;

/// Runs a pass every `retention.prune_every` while chasmd runs.
pub(crate) fn spawn(shared: Weak<Shared>) {
    let _ = thread::Builder::new()
        .name("chasmd-slim".into())
        .spawn(move || {
            crate::history::lower_priority();
            loop {
                let Some(interval) = shared
                    .upgrade()
                    .map(|s| s.settings.config().retention.prune_every)
                else {
                    return;
                };
                thread::sleep(interval);
                if shared
                    .upgrade()
                    .is_some_and(|s| !s.state().global_blockers().is_empty())
                {
                    continue;
                }
                clone_transcripts(&shared);
            }
        });
}

/// Makes clones of the transcript copies not tried yet.
fn clone_transcripts(shared: &Weak<Shared>) {
    let (mut after, mut cloned, mut bytes) = (0, 0, 0);
    while let Some(shared) = shared.upgrade() {
        let files = Files {
            db: &shared.db,
            deleting: &shared.pruning,
        };
        let copy = match files.next_copy(after) {
            Ok(Some(copy)) => copy,
            Ok(None) => break,
            Err(e) => {
                eprintln!("chasmd: cannot look for transcript copies: {e}");
                break;
            }
        };
        after = copy.row;
        let started = Instant::now();
        match files.clone_copy(&copy) {
            Ok(Cloned::Yes(len)) => {
                cloned += 1;
                bytes += len;
            }
            Ok(_) => {}
            // Tried again by the next pass.
            Err(e) => eprintln!("chasmd: cannot make {} a clone: {e}", copy.path.display()),
        }
        drop(shared);
        thread::sleep(started.elapsed() * REST);
    }
    if cloned > 0 {
        eprintln!("chasmd: made {cloned} transcript copies clones ({bytes} bytes)");
    }
}

/// A transcript copy that isn't a clone as far as is known.
#[derive(Debug)]
struct Copy {
    row: i64,
    session: String,
    run: String,
    /// Claude's own file.
    source: PathBuf,
    path: PathBuf,
}

/// What became of a copy.
#[derive(Debug, PartialEq, Eq)]
enum Cloned {
    /// It is a clone now, of this many bytes.
    Yes(u64),
    /// It stays as it is, for good: Claude's file is gone, or doesn't begin
    /// with it, or its file system can't.
    No,
    /// It was deleted meanwhile.
    Gone,
}

struct Files<'a> {
    db: &'a Mutex<Connection>,
    /// Held by whoever deletes or replaces files of runs that ended, but for
    /// those of a session being deleted.
    deleting: &'a Mutex<()>,
}

impl Files<'_> {
    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The first copy after `row` to try, of a session no run of which is
    /// running: a running one is about to supersede its copy.
    fn next_copy(&self, row: i64) -> rusqlite::Result<Option<Copy>> {
        self.db()
            .query_row(
                "SELECT j.rowid, j.session_id, j.run_id, j.source_path, j.copy_path \
                 FROM run_jsonl j WHERE j.rowid > ?1 AND j.clone_tried = 0 \
                 AND j.state = 'copied' AND j.copy_path IS NOT NULL \
                 AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.session_id = j.session_id \
                   AND s.current_run IS NOT NULL AND NOT EXISTS (SELECT 1 FROM runs r \
                     WHERE r.session_id = s.session_id AND r.run_id = s.current_run)) \
                 ORDER BY j.rowid LIMIT 1",
                [row],
                |r| {
                    Ok(Copy {
                        row: r.get(0)?,
                        session: r.get(1)?,
                        run: r.get(2)?,
                        source: PathBuf::from(r.get::<_, String>(3)?),
                        path: PathBuf::from(r.get::<_, String>(4)?),
                    })
                },
            )
            .optional()
    }

    /// Replaces `copy` by a clone if it can be one.
    fn clone_copy(&self, copy: &Copy) -> io::Result<Cloned> {
        let cloned = match self.staged_clone(copy)? {
            Staged::Ready(new) => self.swap(copy, new)?,
            Staged::Never => Cloned::No,
            Staged::Gone => Cloned::Gone,
        };
        if cloned != Cloned::Gone {
            self.db()
                .execute(
                    "UPDATE run_jsonl SET clone_tried = 1 WHERE session_id = ?1 AND run_id = ?2",
                    params![copy.session, copy.run],
                )
                .map_err(io::Error::other)?;
        }
        Ok(cloned)
    }

    /// A clone of Claude's file beside `copy`, cut to its length, synced and
    /// read back equal to it.
    fn staged_clone(&self, copy: &Copy) -> io::Result<Staged> {
        let _throttled = ThrottledDisk::new();
        let old = match File::open(&copy.path) {
            Ok(old) => old,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Staged::Never),
            Err(e) => return Err(e),
        };
        let identity = file_identity(&copy.path)?;
        let len = old.metadata()?.len();
        let source = match File::open(&copy.source) {
            Ok(source) => source,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Staged::Never),
            Err(e) => return Err(e),
        };
        let meta = source.metadata()?;
        if !meta.is_file() || meta.len() < len {
            return Ok(Staged::Never);
        }
        let path = beside(&copy.path)?;
        let new = {
            // A session's rows are deleted before its directory, so nothing
            // is added to one being deleted.
            let db = self.db();
            if !holds(&db, copy).map_err(io::Error::other)? {
                return Ok(Staged::Gone);
            }
            remove_if_there(&path)?;
            match clone_file(&source, &path) {
                Ok(new) => new,
                Err(e) if e.kind() == io::ErrorKind::Unsupported => return Ok(Staged::Never),
                Err(e) => return Err(e),
            }
        };
        let staged = Temporary(path);
        // Claude appended since.
        if new.metadata()?.len() > len {
            new.set_len(len)?;
        }
        new.sync_all()?;
        if !same_bytes(&old, &new)? {
            return Ok(Staged::Never);
        }
        Ok(Staged::Ready(New {
            path: staged,
            len,
            replaces: identity,
        }))
    }

    /// Renames `new` over `copy`, if that is still the file it was compared
    /// with.
    fn swap(&self, copy: &Copy, new: New) -> io::Result<Cloned> {
        let _deleting = self.deleting.lock().unwrap_or_else(|e| e.into_inner());
        {
            let db = self.db();
            if !holds(&db, copy).map_err(io::Error::other)?
                || file_identity(&copy.path).ok() != Some(new.replaces)
            {
                return Ok(Cloned::Gone);
            }
            fs::rename(&new.path.0, &copy.path)?;
        }
        crate::claude_jsonl::sync_parent(&copy.path)?;
        Ok(Cloned::Yes(new.len))
    }
}

/// Whether `copy`'s row still names it.
fn holds(db: &Connection, copy: &Copy) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM run_jsonl WHERE session_id = ?1 AND run_id = ?2 \
         AND copy_path = ?3)",
        params![copy.session, copy.run, copy.path.to_string_lossy()],
        |r| r.get(0),
    )
}

enum Staged {
    Ready(New),
    Never,
    Gone,
}

/// A file ready to replace another.
struct New {
    path: Temporary,
    len: u64,
    /// The identity of the file it was compared with.
    replaces: (u64, u64),
}

/// A file deleted when dropped, unless it was renamed.
struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Where a file to replace `path` is made: always the same place, so what a
/// chasmd that died left there is found and replaced.
fn beside(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("no file name"))?;
    let mut new = std::ffi::OsString::from(".");
    new.push(name);
    new.push(".slim");
    Ok(path.with_file_name(new))
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether both files, read from their start, hold the same bytes.
fn same_bytes(mut a: &File, mut b: &File) -> io::Result<bool> {
    const CHUNK: usize = 256 * 1024;
    let (mut left, mut right) = (Vec::new(), Vec::new());
    loop {
        left.clear();
        right.clear();
        (&mut a).take(CHUNK as u64).read_to_end(&mut left)?;
        (&mut b).take(CHUNK as u64).read_to_end(&mut right)?;
        if left != right {
            return Ok(false);
        }
        if left.is_empty() {
            return Ok(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude_jsonl::{Recorded, Restore, digest, latest, restore};

    const TEXT: &[u8] = b"{\"type\":\"user\"}\n{\"type\":\"assistant\"}\n";

    struct Setup {
        tmp: tempfile::TempDir,
        db: Mutex<Connection>,
        deleting: Mutex<()>,
    }

    impl Setup {
        /// Beside the test binary, where a clone is more likely possible than
        /// in the temporary directory.
        fn new() -> Self {
            let exe = std::env::current_exe().unwrap();
            let tmp = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
            let db = crate::db::open(&tmp.path().join("chasm.sqlite")).unwrap();
            Self {
                tmp,
                db: Mutex::new(db),
                deleting: Mutex::default(),
            }
        }

        fn files(&self) -> Files<'_> {
            Files {
                db: &self.db,
                deleting: &self.deleting,
            }
        }

        fn clones(&self) -> bool {
            let (from, to) = (self.tmp.path().join("a"), self.tmp.path().join("b"));
            fs::write(&from, "a").unwrap();
            let can = clone_file(&File::open(&from).unwrap(), &to).is_ok();
            let _ = fs::remove_file(to);
            can
        }

        /// Session `id`, whose run 1 ended and left a plain copy with
        /// `copied`, Claude's file having `source`.
        fn copy(&self, id: &str, copied: &[u8], source: Option<&[u8]>) -> Recorded {
            let live = self.tmp.path().join(format!("projects/p/{id}.jsonl"));
            let copy = self
                .tmp
                .path()
                .join(format!("{id}/runs/1/claude/{id}.jsonl"));
            for path in [&live, &copy] {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
            }
            if let Some(source) = source {
                fs::write(&live, source).unwrap();
            }
            fs::write(&copy, copied).unwrap();
            let (len, sha) = digest(&copy).unwrap().unwrap();
            let db = self.db.lock().unwrap();
            db.execute(
                "INSERT INTO sessions (session_id, profile_id, cwd, current_run, created_at) \
                 VALUES (?1, 'default', '/', '1', 0)",
                [id],
            )
            .unwrap();
            db.execute(
                "INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
                 VALUES (?1, '1', 'exited', 0)",
                [id],
            )
            .unwrap();
            db.execute(
                "INSERT INTO run_jsonl (session_id, run_id, provider_session_id, state, \
                 source_path, copy_path, len, sha256, recorded_at) \
                 VALUES (?1, '1', ?1, 'copied', ?2, ?3, ?4, ?5, 0)",
                params![
                    id,
                    live.to_string_lossy(),
                    copy.to_string_lossy(),
                    len as i64,
                    sha
                ],
            )
            .unwrap();
            latest(&db, id, id).unwrap().unwrap()
        }

        fn next(&self) -> Option<Copy> {
            self.files().next_copy(0).unwrap()
        }

        fn tried(&self, id: &str) -> bool {
            self.db
                .lock()
                .unwrap()
                .query_row(
                    "SELECT clone_tried FROM run_jsonl WHERE session_id = ?1",
                    [id],
                    |r| r.get(0),
                )
                .unwrap()
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// `copy` is what its run recorded, alone in its directory, and restores
    /// to the same bytes once Claude's file is gone.
    fn restores(copy: &Recorded, bytes: &[u8]) {
        assert_eq!(fs::read(&copy.copy_path).unwrap(), bytes);
        assert_eq!(names(copy.copy_path.parent().unwrap()).len(), 1);
        fs::remove_file(&copy.source_path).unwrap();
        assert_eq!(restore(copy).unwrap(), Restore::Restored);
        assert_eq!(fs::read(&copy.source_path).unwrap(), bytes);
    }

    #[test]
    fn a_copy_of_the_same_or_the_beginning_becomes_a_clone_that_restores() {
        let s = Setup::new();
        let mut longer = TEXT.to_vec();
        // Past a block, so that the cut falls inside a shared one.
        longer.extend(b"{\"more\":1}\n".repeat(3000));
        let (same, start) = (
            s.copy("same", TEXT, Some(TEXT)),
            s.copy("start", &longer[..20_000], Some(&longer)),
        );
        for (copy, bytes) in [(&same, TEXT), (&start, &longer[..20_000])] {
            let before = file_identity(&copy.copy_path).unwrap();
            let next = s.next().unwrap();
            assert_eq!(next.path, copy.copy_path);
            let cloned = s.files().clone_copy(&next).unwrap();
            if s.clones() {
                assert_eq!(cloned, Cloned::Yes(bytes.len() as u64));
                assert_ne!(file_identity(&copy.copy_path).unwrap(), before);
            } else {
                assert_eq!(cloned, Cloned::No);
                assert_eq!(file_identity(&copy.copy_path).unwrap(), before);
            }
        }
        assert!(s.next().is_none());
        assert_eq!(fs::read(&start.source_path).unwrap(), longer);
        restores(&same, TEXT);
        restores(&start, &longer[..20_000]);
    }

    #[test]
    fn a_copy_of_anything_else_stays_and_isnt_tried_again() {
        let s = Setup::new();
        let mut changed = TEXT.to_vec();
        *changed.last_mut().unwrap() = b' ';
        for (id, source) in [
            ("changed", Some(&changed[..])),
            ("shorter", Some(&TEXT[..5])),
            ("gone", None),
        ] {
            let copy = s.copy(id, TEXT, source);
            let before = file_identity(&copy.copy_path).unwrap();
            assert_eq!(
                s.files().clone_copy(&s.next().unwrap()).unwrap(),
                Cloned::No,
                "{id}"
            );
            assert_eq!(file_identity(&copy.copy_path).unwrap(), before);
            assert_eq!(fs::read(&copy.copy_path).unwrap(), TEXT);
            assert_eq!(names(copy.copy_path.parent().unwrap()).len(), 1);
            assert_eq!(fs::read(&copy.source_path).ok().as_deref(), source);
            assert!(s.tried(id));
        }
    }

    /// Whatever a pass was stopped at, the copy is whole and the next pass
    /// finishes.
    #[test]
    fn a_pass_cut_short_leaves_the_copy_and_the_next_one_finishes() {
        let s = Setup::new();
        let copy = s.copy("s", TEXT, Some(TEXT));
        let dir = copy.copy_path.parent().unwrap();
        // Killed while it made the new file: part of one is left.
        fs::write(beside(&copy.copy_path).unwrap(), b"{\"ty").unwrap();
        assert_eq!(fs::read(&copy.copy_path).unwrap(), TEXT);
        s.files().clone_copy(&s.next().unwrap()).unwrap();
        if s.clones() {
            assert_eq!(names(dir), ["s.jsonl"]);
        }
        // Killed after the rename, before it was noted.
        s.db.lock()
            .unwrap()
            .execute("UPDATE run_jsonl SET clone_tried = 0", [])
            .unwrap();
        s.files().clone_copy(&s.next().unwrap()).unwrap();
        assert!(s.next().is_none());
        let _ = fs::remove_file(beside(&copy.copy_path).unwrap());
        restores(&copy, TEXT);
    }

    #[test]
    fn a_copy_deleted_or_replaced_meanwhile_isnt_brought_back() {
        let s = Setup::new();
        if !s.clones() {
            return;
        }
        let copy = s.copy("s", TEXT, Some(TEXT));
        let next = s.next().unwrap();
        let staged = || match s.files().staged_clone(&next).unwrap() {
            Staged::Ready(new) => new,
            _ => panic!("not staged"),
        };
        // Replaced by another file.
        let new = staged();
        fs::remove_file(&copy.copy_path).unwrap();
        fs::write(&copy.copy_path, b"other").unwrap();
        assert_eq!(s.files().swap(&next, new).unwrap(), Cloned::Gone);
        assert_eq!(fs::read(&copy.copy_path).unwrap(), b"other");
        // Pruned.
        fs::write(&copy.copy_path, TEXT).unwrap();
        let new = staged();
        fs::remove_file(&copy.copy_path).unwrap();
        s.db.lock()
            .unwrap()
            .execute("UPDATE run_jsonl SET copy_path = NULL", [])
            .unwrap();
        assert_eq!(s.files().swap(&next, new).unwrap(), Cloned::Gone);
        assert!(names(copy.copy_path.parent().unwrap()).is_empty());
        // Nothing is made for a session already deleted.
        assert!(matches!(
            s.files().clone_copy(&next).unwrap(),
            Cloned::No | Cloned::Gone
        ));
        assert!(names(copy.copy_path.parent().unwrap()).is_empty());
    }

    #[test]
    fn a_session_with_a_running_run_is_left_for_later() {
        let s = Setup::new();
        s.copy("s", TEXT, Some(TEXT));
        let set = |run: &str| {
            s.db.lock()
                .unwrap()
                .execute("UPDATE sessions SET current_run = ?1", [run])
                .unwrap();
        };
        set("2");
        assert!(s.next().is_none());
        assert!(!s.tried("s"));
        set("1");
        assert!(s.next().is_some());
    }
}
