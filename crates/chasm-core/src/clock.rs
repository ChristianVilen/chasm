//! The wall clock chasm shows times against, which a demo can set.
//!
//! With [`ENV`] naming a file that holds milliseconds since the epoch,
//! [`now_ms`] reads that instead of the system clock, so `scripts/demo-app`
//! can date what it sets up and then hold the clock still while it takes
//! screenshots. A missing or unreadable file is the system clock. The file
//! is read again at most every [`REREAD`], so the demo sees a change it
//! makes within that.
//!
//! With [`TEST_SHIFT_ENV`] naming a file that holds milliseconds, a debug
//! build's system clock runs that far ahead, and goes on running: a test's
//! way to reach tomorrow. Monotonic time doesn't move with it, so raising
//! it looks like waking from sleep. Lowering it breaks what must rise, and
//! so does writing the file in place, as an empty one is no shift: rename
//! another over it. Files keep the system's own dates.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Names the file holding the demo's time.
pub const ENV: &str = "CHASM_DEMO_CLOCK";

/// Names the file holding how far a test's clock runs ahead, honoured only
/// in a debug build.
pub const TEST_SHIFT_ENV: &str = "CHASM_TEST_CLOCK_SHIFT";

/// How long a read of the file is used for.
pub const REREAD: Duration = Duration::from_millis(50);

/// Milliseconds since the epoch: the demo's time if one is set, else the
/// system's.
pub fn now_ms() -> i64 {
    demo_ms().unwrap_or_else(system_ms)
}

/// Whether the demo's clock is set, so times hold still and so should
/// whatever moves with time (spinners, blinking carets).
pub fn frozen() -> bool {
    demo_ms().is_some()
}

/// Milliseconds since the epoch on the system clock, whatever the demo's
/// time: for deadlines, which must pass even while the demo holds still.
pub fn system_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
        .saturating_add(shift_ms())
}

/// Microseconds since the epoch on the system clock, for revisions that must
/// rise across restarts.
pub fn system_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
        .saturating_add_signed(shift_ms().saturating_mul(1000))
}

/// A fresh ULID made at [`system_ms`]: for IDs whose age chasmd judges, as
/// it does an action's.
pub fn ulid() -> ulid::Ulid {
    let ms = u64::try_from(system_ms()).unwrap_or(0);
    ulid::Ulid::from_datetime(UNIX_EPOCH + Duration::from_millis(ms))
}

fn demo_ms() -> Option<i64> {
    static FILE: Reread = Reread::new();
    FILE.get(|| std::env::var_os(ENV))
}

/// How far the system clock runs ahead for a test.
fn shift_ms() -> i64 {
    static FILE: Reread = Reread::new();
    FILE.get(|| honoured(cfg!(debug_assertions), std::env::var_os(TEST_SHIFT_ENV)))
        .unwrap_or(0)
}

/// `file` if this is a debug build.
fn honoured(debug_build: bool, file: Option<OsString>) -> Option<OsString> {
    file.filter(|_| debug_build)
}

/// A file of milliseconds, read at most every [`REREAD`].
struct Reread {
    path: OnceLock<Option<PathBuf>>,
    last: Mutex<Option<(Instant, Option<i64>)>>,
}

impl Reread {
    const fn new() -> Self {
        Self {
            path: OnceLock::new(),
            last: Mutex::new(None),
        }
    }

    /// What the file `name` gives, asked once, holds.
    fn get(&self, name: impl FnOnce() -> Option<OsString>) -> Option<i64> {
        let path = self
            .path
            .get_or_init(|| name().filter(|p| !p.is_empty()).map(PathBuf::from))
            .as_ref()?;
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, ms)) = *last
            && at.elapsed() < REREAD
        {
            return ms;
        }
        let ms = read(path);
        *last = Some((Instant::now(), ms));
        ms
    }
}

fn read(path: &std::path::Path) -> Option<i64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_build_ignores_a_tests_shift() {
        let file = Some(OsString::from("/tmp/shift"));
        assert_eq!(honoured(true, file.clone()), file);
        assert_eq!(honoured(false, file), None);
    }

    #[test]
    fn reads_the_file_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clock");
        assert_eq!(read(&path), None);
        std::fs::write(&path, "1796666400000\n").unwrap();
        assert_eq!(read(&path), Some(1_796_666_400_000));
        std::fs::write(&path, "soon").unwrap();
        assert_eq!(read(&path), None);
    }
}
