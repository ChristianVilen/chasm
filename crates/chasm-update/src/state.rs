//! The updater's files in a channel's data directory, `update/`:
//!
//! - `state.json`: the last check's ETag and verified manifest, when to
//!   check next, what the user has seen, and what to clean up ([`State`]).
//! - `update.lock`: held while downloading or installing, never while
//!   waiting on the user, so one process at a time changes the
//!   installation.
//! - `downloads/`: verified archives and changelogs, named by their
//!   SHA-256; a partial download ends in `.part`.

use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const DIR: &str = "update";
const STATE: &str = "state.json";
const LOCK: &str = "update.lock";
const STATE_LOCK: &str = "state.lock";
const DOWNLOADS: &str = "downloads";

/// How often a release build checks while checks succeed.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// The wait after the first failed check, doubling up to
/// [`CHECK_INTERVAL`].
pub const FIRST_BACKOFF: Duration = Duration::from_secs(15 * 60);

/// What `state.json` holds. Unknown or invalid contents read as the
/// default: everything in it can be found again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The ETag of the latest release's manifest when `manifest` was
    /// fetched.
    pub etag: Option<String>,
    /// The latest release's manifest and its signature, as verified.
    pub manifest: Option<String>,
    pub signature: Option<String>,
    /// When the last check finished, in ms since the epoch.
    pub last_check_ms: Option<i64>,
    /// Checks failed in a row since the last success.
    pub failures: u32,
    /// When the next automatic check is due, in ms since the epoch.
    pub next_check_ms: Option<i64>,
    /// The version the user put off with Later: still offered, but quietly.
    pub seen_version: Option<String>,
    /// The newest version whose What's New the app has shown or skipped.
    pub last_seen_version: Option<String>,
    /// A previous installation an update replaced, to delete once the new
    /// one runs.
    pub pending_cleanup: Option<PathBuf>,
}

impl State {
    /// Whether an automatic check is due at `now_ms`.
    pub fn check_due(&self, now_ms: i64) -> bool {
        // A schedule further out than one interval is from a clock that
        // has since jumped back.
        let latest = now_ms.saturating_add(CHECK_INTERVAL.as_millis() as i64);
        self.next_check_ms
            .is_none_or(|next| now_ms >= next || next > latest)
    }

    pub(crate) fn checked(&mut self, now_ms: i64) {
        self.last_check_ms = Some(now_ms);
        self.failures = 0;
        self.next_check_ms = Some(now_ms.saturating_add(CHECK_INTERVAL.as_millis() as i64));
    }

    pub(crate) fn check_failed(&mut self, now_ms: i64) {
        self.failures = self.failures.saturating_add(1);
        let backoff = FIRST_BACKOFF
            .saturating_mul(1 << (self.failures - 1).min(16))
            .min(CHECK_INTERVAL);
        self.next_check_ms = Some(now_ms.saturating_add(backoff.as_millis() as i64));
    }
}

/// A channel's `update/` directory.
#[derive(Clone, Debug)]
pub struct StateDir {
    dir: PathBuf,
}

/// Held while an update downloads or installs; released on drop.
#[derive(Debug)]
pub struct UpdateLock {
    _file: File,
}

impl StateDir {
    /// The `update/` directory of the channel data directory `data_dir`.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join(DIR),
        }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn downloads(&self) -> PathBuf {
        self.dir.join(DOWNLOADS)
    }

    pub(crate) fn ensure(&self) -> Result<()> {
        for dir in [self.dir.clone(), self.downloads()] {
            chasm_core::os::private_dir()
                .recursive(true)
                .create(&dir)
                .map_err(Error::at("create", &dir))?;
        }
        Ok(())
    }

    /// The saved state, or the default if there is none or it can't be
    /// read.
    pub fn load(&self) -> State {
        fs::read(self.dir.join(STATE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Changes the saved state with `f`, under a lock so two processes'
    /// changes don't overwrite each other, and returns the new state.
    pub fn modify(&self, f: impl FnOnce(&mut State)) -> Result<State> {
        self.ensure()?;
        let lock = open_lock(&self.dir.join(STATE_LOCK))?;
        lock.lock().map_err(Error::io("locking the update state"))?;
        let mut state = self.load();
        f(&mut state);
        let path = self.dir.join(STATE);
        let mut tmp =
            tempfile::NamedTempFile::new_in(&self.dir).map_err(Error::at("write", &path))?;
        let json = serde_json::to_vec_pretty(&state).expect("the state serializes");
        tmp.write_all(&json).map_err(Error::at("write", &path))?;
        tmp.persist(&path)
            .map_err(|e| Error::at("write", &path)(e.error))?;
        Ok(state)
    }

    /// Takes the update lock without waiting; [`Error::Busy`] if another
    /// process holds it.
    pub fn lock(&self) -> Result<UpdateLock> {
        self.ensure()?;
        let file = open_lock(&self.dir.join(LOCK))?;
        match file.try_lock() {
            Ok(()) => Ok(UpdateLock { _file: file }),
            Err(fs::TryLockError::WouldBlock) => Err(Error::Busy),
            Err(fs::TryLockError::Error(e)) => Err(Error::io("locking update.lock")(e)),
        }
    }
}

fn open_lock(path: &Path) -> Result<File> {
    chasm_core::os::private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(Error::at("open", path))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60 * 1000;

    #[test]
    fn checks_back_off_after_failures_up_to_the_interval() {
        let mut state = State::default();
        assert!(state.check_due(0));
        state.check_failed(0);
        assert_eq!(state.next_check_ms, Some(15 * MIN));
        state.check_failed(0);
        assert_eq!(state.next_check_ms, Some(30 * MIN));
        for _ in 0..40 {
            state.check_failed(0);
        }
        assert_eq!(state.next_check_ms, Some(360 * MIN));
        assert!(!state.check_due(359 * MIN));
        state.checked(1000);
        assert_eq!(state.failures, 0);
        assert_eq!(state.last_check_ms, Some(1000));
        assert!(state.check_due(1000 + 360 * MIN));
    }

    #[test]
    fn a_schedule_beyond_one_interval_is_due() {
        let now = 1_000_000_000;
        let mut state = State::default();
        state.checked(now);
        assert!(!state.check_due(now));
        // The clock was far ahead when this was written, then corrected.
        state.next_check_ms = Some(now + 360 * MIN + 1);
        assert!(state.check_due(now));
        state.next_check_ms = Some(i64::MAX);
        assert!(state.check_due(now));
        assert!(state.check_due(i64::MAX));
    }

    #[cfg(unix)]
    #[test]
    fn state_survives_a_round_trip_and_bad_files_read_as_default() {
        let data = tempfile::tempdir().unwrap();
        let dir = StateDir::new(data.path());
        assert_eq!(dir.load(), State::default());
        let saved = dir
            .modify(|s| {
                s.etag = Some("\"x\"".into());
                s.seen_version = Some("0.3.0".into());
            })
            .unwrap();
        assert_eq!(dir.load(), saved);
        fs::write(dir.path().join(STATE), "{not json").unwrap();
        assert_eq!(dir.load(), State::default());
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(dir.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn one_process_at_a_time_holds_the_update_lock() {
        let data = tempfile::tempdir().unwrap();
        let dir = StateDir::new(data.path());
        let held = dir.lock().unwrap();
        // A second open file description, as another process has.
        assert!(matches!(dir.lock(), Err(Error::Busy)));
        drop(held);
        dir.lock().unwrap();
    }
}
