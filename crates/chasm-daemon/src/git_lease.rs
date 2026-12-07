//! The git a chasmd runs on a worktree's files keeps running if chasmd is
//! killed, and the next chasmd's recovery must not run git there under
//! it. Each such git holds `git-lease.lock` of the channel open
//! (`chasm_worktree` leases it to them), on which chasmd holds a shared lock:
//! the lock outlives a killed chasmd until its last git exits, and a chasmd
//! starting takes it exclusively first.

use std::fs::{File, OpenOptions, TryLockError};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

const FILE: &str = "git-lease.lock";

/// How long a chasmd starting waits for the git a previous one left.
const WAIT: Duration = Duration::from_secs(30);

/// Waits until no git a previous chasmd of the channel, at `data_dir`,
/// started is left, at most [`WAIT`], then lends the lease to the git
/// this one starts. For the life of the process; a second call does
/// nothing.
pub(crate) fn take(data_dir: &Path) {
    static TAKEN: std::sync::Once = std::sync::Once::new();
    TAKEN.call_once(|| match acquire(data_dir, WAIT) {
        Ok(file) => {
            chasm_worktree::lend_git_lease(file.as_raw_fd());
            // Held, and lent, until the process ends.
            std::mem::forget(file);
        }
        Err(e) => eprintln!("chasmd: git runs without a lease: {e}"),
    });
}

/// The lease file, locked shared once its exclusive lock was taken, or
/// `wait` ran out.
fn acquire(data_dir: &Path, wait: Duration) -> Result<File, String> {
    let path = data_dir.join(FILE);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let deadline = Instant::now() + wait;
    let mut said = false;
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                if !said {
                    eprintln!("chasmd: waiting for git a previous chasmd started to exit");
                    said = true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(TryLockError::WouldBlock) => {
                eprintln!(
                    "chasmd: git a previous chasmd started still runs after {}s; going on",
                    wait.as_secs()
                );
                break;
            }
            Err(TryLockError::Error(e)) => {
                return Err(format!("cannot lock {}: {e}", path.display()));
            }
        }
    }
    file.unlock().ok();
    file.lock_shared()
        .map_err(|e| format!("cannot lock {}: {e}", path.display()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chasmd starting waits for the git a killed one left to exit.
    #[test]
    fn a_chasmd_starting_waits_for_the_git_a_previous_one_left() {
        let tmp = tempfile::tempdir().unwrap();
        // The previous chasmd's lease, held on by its git.
        let left = acquire(tmp.path(), Duration::ZERO).unwrap();
        let held = Duration::from_millis(300);
        let started = Instant::now();
        let git = std::thread::spawn(move || {
            std::thread::sleep(held);
            drop(left);
        });
        acquire(tmp.path(), Duration::from_secs(10)).unwrap();
        assert!(started.elapsed() >= held);
        git.join().unwrap();
    }
}
