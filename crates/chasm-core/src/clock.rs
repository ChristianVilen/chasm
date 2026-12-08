//! The wall clock chasm shows times against, which a demo can set.
//!
//! With [`ENV`] naming a file that holds milliseconds since the epoch,
//! [`now_ms`] reads that instead of the system clock, so `scripts/demo-app`
//! can date what it sets up and then hold the clock still while it takes
//! screenshots. A missing or unreadable file is the system clock. The file
//! is read again at most every [`REREAD`], so the demo sees a change it
//! makes within that.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Names the file holding the demo's time.
pub const ENV: &str = "CHASM_DEMO_CLOCK";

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
}

/// Microseconds since the epoch on the system clock, for revisions that must
/// rise across restarts.
pub fn system_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

fn demo_ms() -> Option<i64> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    static LAST: Mutex<Option<(Instant, Option<i64>)>> = Mutex::new(None);
    let path = PATH
        .get_or_init(|| {
            std::env::var_os(ENV)
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
        })
        .as_ref()?;
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, ms)) = *last
        && at.elapsed() < REREAD
    {
        return ms;
    }
    let ms = read(path);
    *last = Some((Instant::now(), ms));
    ms
}

fn read(path: &std::path::Path) -> Option<i64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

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
