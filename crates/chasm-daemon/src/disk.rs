//! Tells the app while the disk chasmd's data is on is full, when agents'
//! shims hold what they can't save and the agents wait for it.

use std::io::{self, Write};
use std::path::Path;
use std::sync::Weak;
use std::sync::atomic::Ordering;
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
const AGAIN: usize = 8 << 20;

const EVERY: Duration = Duration::from_secs(5);

/// What is written to find out.
const PROBE: &str = ".room";

/// Looks at the disk every few seconds while chasmd runs.
pub(crate) fn spawn(shared: Weak<Shared>) {
    let _ = thread::Builder::new()
        .name("chasmd-disk".into())
        .spawn(move || {
            let every = crate::test_time::or_env("CHASM_TEST_DISK_TICK_MS", EVERY);
            while let Some(shared) = shared.upgrade() {
                let was = shared.disk_full.load(Ordering::Relaxed);
                let is = full(&shared.paths.data_dir, was);
                if is != was {
                    let now = if is { "full" } else { "no longer full" };
                    eprintln!("chasmd: the disk is {now}");
                    shared.disk_full.store(is, Ordering::Relaxed);
                    shared.publish(GlobalMsg::Daemon);
                }
                drop(shared);
                thread::sleep(every);
            }
        });
}

/// Whether the disk `dir` is on is full, which it was before or not.
fn full(dir: &Path, was: bool) -> bool {
    if let Some(full) = pretended() {
        return full;
    }
    if chasm_core::os::free_bytes(dir).is_some_and(|free| free > PLENTY) {
        return false;
    }
    let path = dir.join(PROBE);
    let probe = chasm_core::os::private_file()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .and_then(|mut file| file.write_all(&vec![1; if was { AGAIN } else { LEAST }]));
    let _ = std::fs::remove_file(&path);
    probe.is_err_and(|e| {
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
    fn looking_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        for was in [false, true] {
            assert!(!full(tmp.path(), was));
        }
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}
