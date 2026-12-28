//! The process's open file limit.

#[cfg(unix)]
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// The soft open file limit [`raise_limit`] aims for. launchd starts
/// processes at 256, which a daemon serving many sessions can run out of.
pub const TARGET: u64 = 10240;

/// The soft open file limit before and after [`raise_limit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Raised {
    pub was: u64,
    pub now: u64,
}

/// Raises the soft limit on open files toward [`TARGET`], within the hard
/// limit and, on macOS, `kern.maxfilesperproc`. Never lowers it.
#[cfg(windows)]
pub fn raise_limit() -> std::io::Result<Raised> {
    Ok(Raised { was: 0, now: 0 })
}
#[cfg(unix)]
pub fn raise_limit() -> std::io::Result<Raised> {
    let limit = getrlimit(Resource::Nofile);
    let was = limit.current.unwrap_or(u64::MAX);
    let mut target = TARGET.min(limit.maximum.unwrap_or(u64::MAX));
    if let Some(per_proc) = max_per_process() {
        target = target.min(per_proc);
    }
    if was >= target {
        return Ok(Raised { was, now: was });
    }
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(target),
            maximum: limit.maximum,
        },
    )?;
    Ok(Raised { was, now: target })
}

/// Raises the limit with [`raise_limit`] and logs the outcome to stderr as
/// `name`.
pub fn raise_limit_logged(name: &str) {
    use std::io::Write as _;
    let line = match raise_limit() {
        Ok(Raised { was, now }) if was == now => format!("open file limit {now}"),
        Ok(Raised { was, now }) => format!("open file limit {now} (was {was})"),
        Err(e) => format!("cannot raise the open file limit: {e}"),
    };
    // A log that can't be written, as on a full disk, loses the line.
    let _ = writeln!(std::io::stderr(), "{name}: {line}");
}

#[cfg(target_os = "macos")]
fn max_per_process() -> Option<u64> {
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is NUL-terminated, and `value` and `size` describe
    // a buffer of `size` bytes.
    let ok = unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } == 0;
    (ok && value > 0).then_some(value as u64)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn max_per_process() -> Option<u64> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn raises_and_never_lowers() {
        let first = raise_limit().unwrap();
        assert!(first.now >= first.was);
        let current = getrlimit(Resource::Nofile).current.unwrap_or(u64::MAX);
        assert_eq!(current, first.now);
        let again = raise_limit().unwrap();
        assert_eq!(again.was, again.now);
        assert_eq!(again.now, first.now);
    }
}
