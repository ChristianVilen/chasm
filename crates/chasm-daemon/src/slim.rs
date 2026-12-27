//! Making what ended runs left take less disk, in the background, without
//! losing a byte of it.
//!
//! - **Claude transcript copies** ([`crate::claude_jsonl`]) that hold the
//!   same bytes as Claude's own file, or its beginning, become clones of it,
//!   which share its blocks. A run that ends clones its transcript itself;
//!   this is for the copies made before it did.
//! - **The output of runs** that ended, `out.bin`, is compressed to
//!   `out.bin.zst` ([`crate::packed`]), which [`crate::spool`] reads by the
//!   same offsets.
//!
//! A pass runs on a thread of its own every `retention.prune_every`, one file
//! at a time, resting after each for longer than it took. What it did is kept
//! in `chasm.sqlite`, so it goes on where it was after a restart.
//!
//! # Safety of the files
//!
//! A file is replaced only by one that was synced and then read back equal to
//! it, in one rename. So whatever stops a pass, the old file or the new is
//! there whole. The new one is made as [`STAGED`], outside its session's
//! directory: that rename, under the database's lock, is all that is ever
//! added to a session, and none is to one being deleted. The next chasmd
//! clears what was left half made.
//! Claude's own files are only read.
//!
//! Output is compressed only once its run's end is recorded and its shim has
//! let go of the run's lock, which a shim of any build holds for its whole
//! life. Nothing writes to it after that: a session that goes on does so in a
//! new run. `out.bin` is deleted last, and while it is there it is what is
//! read.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Weak};
use std::thread;
use std::time::{Instant, SystemTime};

use chasm_core::os::{
    FileExt, ThrottledDisk, clone_file, file_identity, free_bytes, on_battery, uncached,
};
use chasm_model::RunSeq;
use chasm_run::session_dir::{OUT, OUT_PACKED, SessionLock};
use rusqlite::{Connection, OptionalExtension, params};

use crate::Shared;
use crate::packed::{self, Packed};
use crate::source::{RunSource, parse_run};

/// Output shorter than this stays as it is: there is little to save.
const WORTHWHILE: u64 = 64 << 10;

/// Space left free besides the file being made, for everything else that
/// writes meanwhile.
const SPARE: u64 = 512 << 20;

/// How many times as long as a file took a pass rests after it.
const REST: u32 = 4;

/// The file being made, in the directory of the sessions' own, so that it is
/// on the same disk. One is made at a time.
const STAGED: &str = ".slim";

fn staged(shared: &Shared) -> PathBuf {
    let sessions = shared.paths.data_dir.join(chasm_run::SESSIONS_DIR);
    sessions.join(STAGED)
}

/// Runs a pass every `retention.prune_every` while chasmd runs.
pub(crate) fn spawn(shared: Weak<Shared>) {
    let _ = thread::Builder::new()
        .name("chasmd-slim".into())
        .spawn(move || {
            crate::history::lower_priority();
            if let Some(shared) = shared.upgrade() {
                let _ = fs::remove_file(staged(&shared));
            }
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
                pack_outputs(&shared);
            }
        });
}

/// Makes clones of the transcript copies not tried yet, while the machine
/// isn't on its battery.
fn clone_transcripts(shared: &Weak<Shared>) {
    let (mut after, mut cloned, mut bytes) = (0, 0, 0);
    while let Some(shared) = shared.upgrade() {
        let files = Files {
            db: &shared.db,
            deleting: &shared.pruning,
            staged: staged(&shared),
        };
        let copy = match files.next_copy(after) {
            Ok(Some(copy)) => copy,
            Ok(None) => break,
            Err(e) => {
                eprintln!("chasmd: cannot look for transcript copies: {e}");
                break;
            }
        };
        if on_battery() {
            break;
        }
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

/// Compresses the output of ended runs not compressed yet, while the machine
/// isn't on its battery.
fn pack_outputs(shared: &Weak<Shared>) {
    let (mut after, mut packed, mut before, mut now) = (0, 0, 0, 0);
    while let Some(shared) = shared.upgrade() {
        let files = Files {
            db: &shared.db,
            deleting: &shared.pruning,
            staged: staged(&shared),
        };
        let run = match files.next_run(after) {
            Ok(Some(run)) => run,
            Ok(None) => break,
            Err(e) => {
                eprintln!("chasmd: cannot look for output to compress: {e}");
                break;
            }
        };
        if on_battery() {
            break;
        }
        after = run.row;
        let started = Instant::now();
        match files.pack(shared.engine().source(), &run, free_bytes) {
            Ok(Packing::Done { raw, file }) => {
                packed += 1;
                before += raw;
                now += file;
            }
            Ok(_) => {}
            // Tried again by the next pass.
            Err(e) => eprintln!(
                "chasmd: cannot compress the output of run {} of {}: {e}",
                run.run, run.session
            ),
        }
        drop(shared);
        thread::sleep(started.elapsed() * REST);
    }
    if packed > 0 {
        eprintln!("chasmd: compressed the output of {packed} runs from {before} to {now} bytes");
    }
}

/// A run that ended whose output isn't compressed as far as is known.
#[derive(Debug)]
struct Run {
    row: i64,
    session: String,
    run: RunSeq,
}

/// What became of a run's output.
#[derive(Debug, PartialEq, Eq)]
enum Packing {
    /// It is compressed now, from `raw` bytes to `file`.
    Done { raw: u64, file: u64 },
    /// There is nothing to do for good: it is compressed, short or missing, or
    /// wouldn't get smaller.
    Settled,
    /// A shim still has it, it changed, or the disk is too full: not now.
    Later,
    /// Its session was deleted meanwhile.
    Gone,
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
    /// Where a file is made ([`STAGED`]).
    staged: PathBuf,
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

    /// The first run of an agent after `row` whose output to look at.
    fn next_run(&self, mut row: i64) -> rusqlite::Result<Option<Run>> {
        loop {
            let next: Option<(i64, String, String)> = self
                .db()
                .query_row(
                    "SELECT r.rowid, r.session_id, r.run_id FROM runs r \
                     JOIN sessions s ON s.session_id = r.session_id \
                     WHERE r.rowid > ?1 AND r.packed = 0 ORDER BY r.rowid LIMIT 1",
                    [row],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((at, session, run)) = next else {
                return Ok(None);
            };
            row = at;
            if let Some(run) = parse_run(&run) {
                return Ok(Some(Run { row, session, run }));
            }
        }
    }

    /// Compresses the output of `run` if nothing can write to it any more
    /// and `free` says that there is room.
    fn pack(
        &self,
        source: &RunSource,
        run: &Run,
        free: impl Fn(&Path) -> Option<u64>,
    ) -> io::Result<Packing> {
        let dir = source.dir(&run.session, run.run);
        let done = match self.staged_pack(&dir, run, free)? {
            Pack::Ready(new) => self.swap_pack(&dir, run, new)?,
            Pack::Not(done) => done,
        };
        if matches!(done, Packing::Done { .. } | Packing::Settled) {
            self.db()
                .execute(
                    "UPDATE runs SET packed = 1 WHERE session_id = ?1 AND run_id = ?2",
                    params![run.session, run.run.to_string()],
                )
                .map_err(io::Error::other)?;
        }
        Ok(done)
    }

    /// The compressed output of the run in `dir`, synced and read back equal
    /// to it.
    fn staged_pack(
        &self,
        dir: &Path,
        run: &Run,
        free: impl Fn(&Path) -> Option<u64>,
    ) -> io::Result<Pack> {
        let _throttled = ThrottledDisk::new();
        let raw = match File::open(dir.join(OUT)) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Pack::Not(Packing::Settled));
            }
            Err(e) => return Err(e),
        };
        // A shim that is still there may write it, or read it to a client.
        if SessionLock::try_acquire(dir)?.is_none() {
            return Ok(Pack::Not(Packing::Later));
        }
        let was = State::of(&raw)?;
        if was.len < WORTHWHILE {
            return Ok(Pack::Not(Packing::Settled));
        }
        if free(dir).is_some_and(|free| free < was.len + SPARE) {
            return Ok(Pack::Not(Packing::Later));
        }
        let replaces = file_identity(&dir.join(OUT))?;
        if !ended(&self.db(), run).map_err(io::Error::other)? {
            return Ok(Pack::Not(Packing::Gone));
        }
        remove_if_there(&self.staged)?;
        let new = chasm_core::os::private_file()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&self.staged)?;
        let staged = Temporary(self.staged.clone());
        uncached(&new);
        uncached(&raw);
        packed::compress(&raw, &new, packed::BLOCK)?;
        // When output was last written says when its worktree was last used.
        new.set_modified(was.modified)?;
        new.sync_all()?;
        // From the disk rather than from memory, where the system can.
        uncached(&new);
        let file = new.metadata()?.len();
        if file >= was.len {
            return Ok(Pack::Not(Packing::Settled));
        }
        if !unpacks_to(new, &raw)? {
            return Err(io::Error::other("it doesn't read back the same"));
        }
        uncached(&raw);
        Ok(Pack::Ready(NewPack {
            path: staged,
            file,
            raw,
            was,
            replaces,
        }))
    }

    /// Puts `new` in its place and deletes the output it was made of, if that
    /// is still as it was.
    fn swap_pack(&self, dir: &Path, run: &Run, new: NewPack) -> io::Result<Packing> {
        let _deleting = self.deleting.lock().unwrap_or_else(|e| e.into_inner());
        let raw = dir.join(OUT);
        {
            let db = self.db();
            if !ended(&db, run).map_err(io::Error::other)? {
                return Ok(Packing::Gone);
            }
            if file_identity(&raw).ok() != Some(new.replaces) || State::of(&new.raw)? != new.was {
                return Ok(Packing::Later);
            }
            fs::rename(&new.path.0, dir.join(OUT_PACKED))?;
        }
        // Its name is on the disk before the other file goes.
        chasm_core::os::sync_dir(dir)?;
        // On Windows a file that is open may not be gone once deleted.
        drop(new.raw);
        remove_if_there(&raw)?;
        Ok(Packing::Done {
            raw: new.was.len,
            file: new.file,
        })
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

    /// A clone of Claude's file, cut to the length of `copy`, synced and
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
        if !holds(&self.db(), copy).map_err(io::Error::other)? {
            return Ok(Staged::Gone);
        }
        remove_if_there(&self.staged)?;
        let new = match clone_file(&source, &self.staged) {
            Ok(new) => new,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => return Ok(Staged::Never),
            Err(e) => return Err(e),
        };
        let staged = Temporary(self.staged.clone());
        // Claude appended since.
        if new.metadata()?.len() > len {
            new.set_len(len)?;
        }
        new.sync_all()?;
        uncached(&old);
        uncached(&new);
        let same = same_bytes(&old, &new)?;
        uncached(&old);
        uncached(&new);
        if !same {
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
            // A session's rows are deleted before its directory, so nothing
            // is added to one being deleted.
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

/// Whether `run`'s end is recorded, and its session not deleted.
fn ended(db: &Connection, run: &Run) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM runs JOIN sessions USING (session_id) \
         WHERE session_id = ?1 AND run_id = ?2)",
        params![run.session, run.run.to_string()],
        |r| r.get(0),
    )
}

/// Whether the compressed output `packed` is that of `raw`, all of it.
fn unpacks_to(packed: File, raw: &File) -> io::Result<bool> {
    let read = Packed::open(packed).and_then(|packed| {
        let mut expected = Vec::new();
        let mut same = packed.len() == raw.metadata()?.len();
        packed.read(0, packed.len(), |offset, bytes| {
            if same {
                expected.resize(bytes.len(), 0);
                raw.read_exact_at(&mut expected, offset)?;
                same = expected == bytes;
            }
            Ok(())
        })?;
        Ok(same)
    });
    match read {
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Ok(false),
        read => read,
    }
}

enum Pack {
    Ready(NewPack),
    Not(Packing),
}

/// A compressed output ready to take the place of the one it was made of.
struct NewPack {
    path: Temporary,
    /// Its length.
    file: u64,
    raw: File,
    was: State,
    replaces: (u64, u64),
}

/// What changes in a file that is written to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct State {
    len: u64,
    modified: SystemTime,
}

impl State {
    fn of(file: &File) -> io::Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            len: meta.len(),
            modified: meta.modified()?,
        })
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

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether the rest of both holds the same bytes.
pub(crate) fn same_bytes(mut a: impl Read, mut b: impl Read) -> io::Result<bool> {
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
                staged: self.tmp.path().join(STAGED),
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
        fs::write(s.files().staged, b"{\"ty").unwrap();
        assert_eq!(fs::read(&copy.copy_path).unwrap(), TEXT);
        s.files().clone_copy(&s.next().unwrap()).unwrap();
        assert_eq!(names(dir), ["s.jsonl"]);
        // Killed after the rename, before it was noted.
        s.db.lock()
            .unwrap()
            .execute("UPDATE run_jsonl SET clone_tried = 0", [])
            .unwrap();
        s.files().clone_copy(&s.next().unwrap()).unwrap();
        assert!(s.next().is_none());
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

    /// Output as an agent prints it, `len` bytes: lines, some long and some
    /// said twice.
    fn output(len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut x = 7u32;
        while out.len() < len {
            let mut long = String::new();
            for _ in 0..x % 5000 {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                long.push(char::from(b'a' + (x >> 24) as u8 % 26));
            }
            x = x.wrapping_add(1);
            out.extend(format!("{{\"a\":\"{long}\",\"b\":\"{long}\"}}\n").bytes());
        }
        out.truncate(len);
        out
    }

    impl Setup {
        fn source(&self) -> RunSource {
            let channel = chasm_core::channel::Channel::parse("test-slim").unwrap();
            let paths = chasm_core::channel::ChannelPaths::new(channel, self.tmp.path(), 501);
            RunSource::new(paths)
        }

        /// Session `id`, whose run 1 ended after printing `out`; its
        /// directory.
        fn ran(&self, id: &str, out: &[u8]) -> PathBuf {
            let dir = self.source().dir(id, RunSeq(1));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(OUT), out).unwrap();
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
            dir
        }

        fn run(&self) -> Option<Run> {
            self.files().next_run(0).unwrap()
        }

        fn pack(&self) -> io::Result<Packing> {
            let run = self.run().expect("a run to look at");
            self.files().pack(&self.source(), &run, |_| None)
        }

        fn staged(&self, dir: &Path) -> NewPack {
            let run = self.run().unwrap();
            match self.files().staged_pack(dir, &run, |_| None).unwrap() {
                Pack::Ready(new) => new,
                Pack::Not(why) => panic!("{why:?}"),
            }
        }
    }

    fn read(dir: &Path, from: u64, to: Option<u64>) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        crate::spool::read_out(dir, from, to, |at, bytes| {
            assert_eq!(at, from + out.len() as u64);
            out.extend_from_slice(bytes);
            Ok(())
        })?;
        Ok(out)
    }

    const LEN: usize = packed::FIRST + packed::BLOCK + 200_000;

    #[test]
    fn output_is_compressed_and_reads_the_same_by_offset() {
        let s = Setup::new();
        let out = output(LEN);
        let dir = s.ran("s", &out);
        let then = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let file = File::options().write(true).open(dir.join(OUT)).unwrap();
        file.set_modified(then).unwrap();
        let before = crate::spool::out_stat(&dir).unwrap();
        assert_eq!(crate::spool::out_path(&dir), dir.join(OUT));

        let Packing::Done { raw, file } = s.pack().unwrap() else {
            panic!("not compressed");
        };
        assert_eq!(raw, LEN as u64);
        assert!(file < raw * 3 / 4, "{file}");
        assert_eq!(names(&dir), [OUT_PACKED, "shim.lock"]);
        assert_eq!(crate::spool::out_stat(&dir).unwrap(), before);
        assert_eq!(crate::spool::out_path(&dir), dir.join(OUT_PACKED));
        assert!(s.run().is_none());

        assert!(read(&dir, 0, None).unwrap() == out);
        let (second, third) = (packed::FIRST, packed::FIRST + packed::BLOCK);
        for (from, to) in [
            (0, 1),
            (5000, 90_000),
            (second - 10, second + 10),
            (second - 10, third + 10),
            (third - 10, third + 10),
            (third, LEN),
            (LEN - 1, LEN),
            (LEN, LEN),
        ] {
            let got = read(&dir, from as u64, Some(to as u64)).unwrap();
            assert!(got == out[from..to], "{from}..{to}");
        }
        assert!(read(&dir, LEN as u64, None).unwrap().is_empty());
        let past = read(&dir, 0, Some(LEN as u64 + 1)).unwrap_err();
        assert_eq!(past.kind(), io::ErrorKind::UnexpectedEof);
    }

    /// Bytes that don't compress stay as they are, and aren't tried again.
    #[test]
    fn output_that_wouldnt_get_smaller_stays() {
        let s = Setup::new();
        let mut x = 1u64;
        let out: Vec<u8> = std::iter::repeat_with(|| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()
        })
        .take(20_000)
        .flatten()
        .collect();
        let dir = s.ran("s", &out);
        assert_eq!(s.pack().unwrap(), Packing::Settled);
        assert!(s.run().is_none());
        assert_eq!(names(&dir), [OUT, "shim.lock"]);
        assert!(!s.files().staged.exists());
    }

    /// The database is free while a file is made: only the last rename
    /// needs it.
    #[test]
    fn nothing_is_added_to_a_session_while_its_file_is_made() {
        let s = Setup::new();
        let dir = s.ran("s", &output(100_000));
        let new = s.staged(&dir);
        assert_eq!(names(&dir), [OUT, "shim.lock"]);
        // Deleted meanwhile, rows first.
        let run = s.run().unwrap();
        s.db.lock()
            .unwrap()
            .execute("DELETE FROM sessions", [])
            .unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(s.files().swap_pack(&dir, &run, new).unwrap(), Packing::Gone);
        assert!(!dir.exists() && !s.files().staged.exists());
    }

    #[test]
    fn short_and_missing_output_is_settled_as_it_is() {
        let s = Setup::new();
        let short = s.ran("short", b"{}\n");
        assert_eq!(s.pack().unwrap(), Packing::Settled);
        assert_eq!(read(&short, 0, None).unwrap(), b"{}\n");
        let none = s.ran("none", b"");
        fs::remove_file(none.join(OUT)).unwrap();
        assert_eq!(s.pack().unwrap(), Packing::Settled);
        assert!(s.run().is_none());
        assert!(read(&none, 0, None).unwrap().is_empty());
    }

    /// Wherever a pass was stopped, the output reads whole and the next pass
    /// finishes.
    #[test]
    fn a_pass_cut_short_anywhere_leaves_output_that_reads() {
        let out = output(300_000);
        let whole = |dir: &Path| assert!(read(dir, 0, None).unwrap() == out);
        let finishes = |s: &Setup, dir: &Path| {
            assert!(matches!(s.pack().unwrap(), Packing::Done { .. }));
            whole(dir);
            assert_eq!(names(dir), [OUT_PACKED, "shim.lock"]);
            assert!(s.run().is_none());
        };
        // While the new file was written.
        let s = Setup::new();
        let dir = s.ran("s", &out);
        fs::write(s.files().staged, b"half").unwrap();
        whole(&dir);
        finishes(&s, &dir);
        // Between the rename and the deletion, the renamed file good or not.
        for damaged in [false, true] {
            let s = Setup::new();
            let dir = s.ran("s", &out);
            let new = s.staged(&dir);
            fs::rename(&new.path.0, dir.join(OUT_PACKED)).unwrap();
            if damaged {
                fs::write(dir.join(OUT_PACKED), b"").unwrap();
            }
            whole(&dir);
            finishes(&s, &dir);
        }
        // Between the deletion and the note of it.
        let s = Setup::new();
        let dir = s.ran("s", &out);
        s.pack().unwrap();
        let db = s.db.lock().unwrap();
        db.execute("UPDATE runs SET packed = 0", []).unwrap();
        drop(db);
        whole(&dir);
        assert_eq!(s.pack().unwrap(), Packing::Settled);
        whole(&dir);
        assert!(s.run().is_none());
    }

    #[test]
    fn a_compressed_file_that_reads_otherwise_is_told() {
        let tmp = tempfile::tempdir().unwrap();
        let out = output(100_000);
        let path = tmp.path().join("raw");
        fs::write(&path, &out).unwrap();
        let raw = File::open(&path).unwrap();
        let mut good = Vec::new();
        packed::compress(&out[..], &mut good, 30_000).unwrap();
        let mut other = out.clone();
        other[70_000] ^= 1;
        let mut wrong = Vec::new();
        packed::compress(&other[..], &mut wrong, 30_000).unwrap();
        let mut short = Vec::new();
        packed::compress(&out[..90_000], &mut short, 30_000).unwrap();
        let mut damaged = good.clone();
        damaged[good.len() / 2] ^= 1;
        let cut = good[..good.len() - 1].to_vec();
        for (bytes, same) in [
            (&good, true),
            (&wrong, false),
            (&short, false),
            (&damaged, false),
            (&cut, false),
        ] {
            let packed = tmp.path().join("packed");
            fs::write(&packed, bytes).unwrap();
            assert_eq!(
                unpacks_to(File::open(&packed).unwrap(), &raw).unwrap(),
                same
            );
        }
    }

    /// A shim of any build holds its run's lock until it exits.
    #[test]
    fn output_a_shim_still_has_waits() {
        let s = Setup::new();
        let out = output(100_000);
        let dir = s.ran("s", &out);
        let shim = SessionLock::try_acquire(&dir).unwrap().unwrap();
        assert_eq!(s.pack().unwrap(), Packing::Later);
        assert!(fs::read(dir.join(OUT)).unwrap() == out);
        assert_eq!(names(&dir), [OUT, "shim.lock"]);
        drop(shim);
        assert!(matches!(s.pack().unwrap(), Packing::Done { .. }));
    }

    #[test]
    fn output_written_to_or_deleted_meanwhile_is_left() {
        let s = Setup::new();
        let mut out = output(100_000);
        let dir = s.ran("s", &out);
        let run = s.run().unwrap();
        let new = s.staged(&dir);
        let mut file = File::options().append(true).open(dir.join(OUT)).unwrap();
        io::Write::write_all(&mut file, b"more\n").unwrap();
        out.extend(b"more\n");
        assert_eq!(
            s.files().swap_pack(&dir, &run, new).unwrap(),
            Packing::Later
        );
        assert_eq!(names(&dir), [OUT, "shim.lock"]);
        assert!(read(&dir, 0, None).unwrap() == out);

        let new = s.staged(&dir);
        s.db.lock()
            .unwrap()
            .execute("DELETE FROM sessions", [])
            .unwrap();
        assert_eq!(s.files().swap_pack(&dir, &run, new).unwrap(), Packing::Gone);
        assert_eq!(names(&dir), [OUT, "shim.lock"]);
        let none = s.files().staged_pack(&dir, &run, |_| None).unwrap();
        assert!(matches!(none, Pack::Not(Packing::Gone)));
        assert_eq!(names(&dir), [OUT, "shim.lock"]);
    }

    #[test]
    fn a_disk_without_room_is_left_alone() {
        let s = Setup::new();
        let dir = s.ran("s", &output(100_000));
        let run = s.run().unwrap();
        let little = |_: &Path| Some(100_000 + SPARE - 1);
        let done = s.files().pack(&s.source(), &run, little).unwrap();
        assert_eq!(done, Packing::Later);
        assert_eq!(names(&dir), [OUT, "shim.lock"]);
        let enough = |_: &Path| Some(100_000 + SPARE);
        let done = s.files().pack(&s.source(), &run, enough).unwrap();
        assert!(matches!(done, Packing::Done { .. }));
    }

    /// A write that fails partway, as on a disk that filled up meanwhile.
    #[cfg(unix)]
    #[test]
    fn a_disk_that_fills_up_meanwhile_leaves_the_output() {
        let s = Setup::new();
        let out = output(400_000);
        let dir = s.ran("s", &out);
        let limit = |bytes: libc::rlim_t| {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: `limit` outlives both calls. Each test is a process of
            // its own.
            unsafe {
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit);
                limit.rlim_cur = bytes.min(limit.rlim_max);
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
            }
        };
        // SQLite's own files are longer than what the test lets be written.
        let run = s.run().unwrap();
        limit(50_000);
        let failed = s.files().staged_pack(&dir, &run, |_| None);
        limit(libc::rlim_t::MAX);
        assert!(failed.is_err());
        assert_eq!(names(&dir), [OUT, "shim.lock"]);
        assert!(read(&dir, 0, None).unwrap() == out);
        assert!(matches!(s.pack().unwrap(), Packing::Done { .. }));
    }

    /// Readers at every moment of a pass see the whole output.
    #[test]
    fn output_reads_whole_while_it_is_compressed() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let s = Setup::new();
        let out = output(1_500_000);
        let dirs: Vec<_> = (0..12).map(|i| s.ran(&format!("s{i}"), &out)).collect();
        let (done, reads) = (AtomicBool::new(false), AtomicUsize::new(0));
        std::thread::scope(|threads| {
            for reader in 0..4 {
                let (dirs, out, done, reads) = (&dirs, &out, &done, &reads);
                threads.spawn(move || {
                    let mut n = reader;
                    while !done.load(Ordering::Relaxed) {
                        let dir = &dirs[n % dirs.len()];
                        let from = (n * 7919) % out.len();
                        let to = (from + 100_000).min(out.len());
                        let got = read(dir, from as u64, Some(to as u64)).unwrap();
                        assert!(got == out[from..to]);
                        let stat = crate::spool::out_stat(dir).unwrap();
                        assert_eq!(stat.len, out.len() as u64);
                        reads.fetch_add(1, Ordering::Relaxed);
                        n += 1;
                    }
                });
            }
            while s.run().is_some() {
                assert!(matches!(s.pack().unwrap(), Packing::Done { .. }));
            }
            done.store(true, Ordering::Relaxed);
        });
        assert!(reads.load(Ordering::Relaxed) > 50);
        for dir in &dirs {
            assert!(read(dir, 0, None).unwrap() == out);
        }
    }

    /// Killed with SIGKILL at any moment, a pass leaves the whole output, and
    /// the passes after it finish.
    #[cfg(unix)]
    #[test]
    fn output_survives_a_pass_killed_at_any_moment() {
        const AT: &str = "CHASM_TEST_SLIM_KILLED";
        const NAME: &str = "slim::tests::output_survives_a_pass_killed_at_any_moment";
        let out = output(3_000_000);
        if let Some(root) = std::env::var_os(AT) {
            let root = PathBuf::from(root);
            let db = Mutex::new(crate::db::open(&root.join("chasm.sqlite")).unwrap());
            let deleting = Mutex::default();
            let files = Files {
                db: &db,
                deleting: &deleting,
                staged: root.join(STAGED),
            };
            let channel = chasm_core::channel::Channel::parse("test-slim").unwrap();
            let paths = chasm_core::channel::ChannelPaths::new(channel, &root, 501);
            let source = RunSource::new(paths);
            fs::write(root.join("started"), "").unwrap();
            while let Some(run) = files.next_run(0).unwrap() {
                files.pack(&source, &run, |_| None).unwrap();
            }
            return;
        }
        let s = Setup::new();
        let dirs: Vec<_> = (0..12).map(|i| s.ran(&format!("s{i}"), &out)).collect();
        let started = s.tmp.path().join("started");
        let mut kills = 0;
        for n in 0..400u64 {
            let _ = fs::remove_file(&started);
            let mut pass = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env(AT, s.tmp.path())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            while !started.exists() && pass.try_wait().unwrap().is_none() {
                std::thread::yield_now();
            }
            // Longer now and then, so that the passes get on.
            std::thread::sleep(std::time::Duration::from_micros((n * 1_237) % 40_000));
            let killed = pass.try_wait().unwrap().is_none();
            kills += usize::from(killed);
            let _ = pass.kill();
            let status = pass.wait().unwrap();
            assert!(killed || status.success());
            for dir in &dirs {
                assert_eq!(crate::spool::out_stat(dir).unwrap().len, out.len() as u64);
            }
            if s.run().is_none() {
                break;
            }
        }
        while s.run().is_some() {
            s.pack().unwrap();
        }
        for dir in &dirs {
            assert!(read(dir, 0, None).unwrap() == out);
            assert_eq!(names(dir), [OUT_PACKED, "shim.lock"]);
        }
        assert!(kills > 3, "{kills}");
        eprintln!("killed {kills} passes");
    }
}
