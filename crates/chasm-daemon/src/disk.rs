//! Tells the app while the disk chasmd's data is on is full, when agents'
//! shims hold what they can't save and the agents wait for it.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, Weak};
use std::thread;
use std::time::Duration;

use crate::Shared;
use crate::publish::global::GlobalMsg;

/// With more room than this the disk isn't full. With less, only a write
/// tells: file systems keep some of what they say is free to themselves.
const PLENTY: u64 = 1 << 30;

/// What must fit for the disk not to be full, and what for it not to be any
/// more, so that a disk at its limit doesn't go back and forth.
const LEAST: usize = 256 << 10;
const AGAIN: usize = 1 << 20;

/// With less room than this every look writes. With more, only one that finds
/// an eighth less free than the last that wrote does.
const SCARCE: u64 = 128 << 20;

const EVERY: Duration = Duration::from_secs(5);

/// What is written to find out.
const PROBE: &str = ".room";

/// Looks at the disk every few seconds while chasmd runs.
pub(crate) fn spawn(shared: Weak<Shared>) {
    let _ = thread::Builder::new()
        .name("chasmd-disk".into())
        .spawn(move || {
            let every = crate::test_time::or_env("CHASM_TEST_DISK_TICK_MS", EVERY);
            if let Some(shared) = shared.upgrade() {
                // What a chasmd killed while it looked left.
                for dir in dirs(&shared) {
                    let _ = std::fs::remove_file(dir.join(PROBE));
                }
            }
            let mut fitted = None;
            while let Some(shared) = shared.upgrade() {
                let was = shared.disk_full.load(Ordering::Relaxed);
                let is = full(&shared.paths.data_dir, was, &mut fitted);
                if is != was {
                    let now = if is { "full" } else { "no longer full" };
                    eprintln!("chasmd: the disk is {now}");
                    shared.disk_full.store(is, Ordering::Relaxed);
                    shared.publish(GlobalMsg::Daemon);
                }
                drop(shared);
                // Here for want of a timer of its own.
                crate::packed::forget_unused();
                thread::sleep(every);
            }
        });
}

/// Whether what failed with `error` did as the disk is full. The error says so
/// even if there is room again; one of SQLite's shared memory may not, and
/// then a write tells. The sessions may be on another disk than the database.
pub(crate) fn is_why(shared: &Shared, error: &str) -> bool {
    says_full(error)
        || pretended().unwrap_or_else(|| dirs(shared).iter().any(|dir| !fits(dir, LEAST)))
}

/// Whether `error` is the text of SQLite's or the system's error for a full
/// disk or a used-up quota.
fn says_full(error: &str) -> bool {
    #[cfg(unix)]
    const CODES: [i32; 2] = [libc::ENOSPC, libc::EDQUOT];
    // `ERROR_DISK_FULL` and `ERROR_DISK_QUOTA_EXCEEDED`.
    #[cfg(windows)]
    const CODES: [i32; 2] = [112, 1295];
    error.contains("database or disk is full")
        || (CODES.iter())
            .any(|&code| error.contains(&io::Error::from_raw_os_error(code).to_string()))
}

fn dirs(shared: &Shared) -> [PathBuf; 2] {
    let data = &shared.paths.data_dir;
    [data.clone(), data.join(chasm_run::SESSIONS_DIR)]
}

/// Whether the disk `dir` is on is full, which it was before or not. `fitted`
/// is what was free when the last write to find out fitted, kept from one
/// look to the next.
fn full(dir: &Path, was: bool, fitted: &mut Option<u64>) -> bool {
    if let Some(full) = pretended() {
        return full;
    }
    let free = chasm_core::os::free_bytes(dir);
    if let Some(free) = free
        && (free > PLENTY
            || !was && free > SCARCE && fitted.is_some_and(|fitted| free > fitted - fitted / 8))
    {
        return false;
    }
    let full = !fits(dir, if was { AGAIN } else { LEAST });
    *fitted = free.filter(|_| !full);
    full
}

/// Whether `len` bytes can be written in `dir`; also if they can't for another
/// reason than room.
fn fits(dir: &Path, len: usize) -> bool {
    // One at a time, as each writes and deletes the same file.
    static LOOKING: Mutex<()> = Mutex::new(());
    let _looking = LOOKING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(PROBE);
    let probe = chasm_core::os::private_file()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .and_then(|mut file| {
            file.write_all(&vec![1; len])?;
            // Some file systems find room only as they write it back.
            file.sync_data()
        });
    let _ = std::fs::remove_file(&path);
    !probe.is_err_and(|e| {
        matches!(
            e.kind(),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
        )
    })
}

/// A test makes the disk full by making the file `CHASM_TEST_DISK_FULL`
/// names.
fn pretended() -> Option<bool> {
    let file = std::env::var_os("CHASM_TEST_DISK_FULL").filter(|_| cfg!(debug_assertions))?;
    Some(Path::new(&file).exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_says_whether_the_disk_was_full() {
        let sqlite = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
            None,
        );
        assert!(says_full(&format!("cannot commit: {sqlite}")), "{sqlite}");
        #[cfg(unix)]
        for code in [libc::ENOSPC, libc::EDQUOT] {
            let e = io::Error::from_raw_os_error(code);
            assert!(says_full(&format!("cannot append: {e}")), "{e}");
        }
        assert!(!says_full("disk I/O error"));
    }

    #[test]
    fn looking_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        for was in [false, true] {
            assert!(!full(tmp.path(), was, &mut None));
        }
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}
