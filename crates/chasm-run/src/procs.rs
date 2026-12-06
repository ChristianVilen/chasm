//! macOS process queries for the boot check and leftover cleanup.
//!
//! Claude's Bash tool runs commands in their own process groups, so ending
//! the child's group leaves them running. [`terminate_leftovers`] finds them
//! two ways:
//!
//! - By session. The shim leads its own session, and descendants that only
//!   change process group stay in it. This works only while the shim is
//!   alive, since a session ID can be reused once its last member is gone.
//! - By environment. Every process started under the child inherits
//!   [`RUN_TOKEN_ENV`](crate::session_dir::RUN_TOKEN_ENV) set to the run's
//!   globally unique token, read back through
//!   `KERN_PROCARGS2`. This also finds descendants that called `setsid`,
//!   but macOS withholds the environment of platform binaries
//!   (`/bin/sleep`, `/bin/zsh`) even from the same user.

use std::ffi::CStr;
use std::io;
use std::mem::{MaybeUninit, size_of};

/// A process as the kernel describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: i32,
    pub ppid: i32,
    pub uid: u32,
    pub pgid: i32,
    /// Start time in microseconds since the Unix epoch.
    pub start_us: u64,
    pub zombie: bool,
}

/// `kern.bootsessionuuid`: changes on every boot.
pub fn boot_session_uuid() -> io::Result<String> {
    let name = c"kern.bootsessionuuid";
    let mut buf = [0u8; 64];
    let mut len = buf.len();
    // SAFETY: `buf` is valid for `len` bytes and `name` is NUL-terminated.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    let value = CStr::from_bytes_until_nul(&buf[..len])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(value.to_string_lossy().into_owned())
}

/// When this boot started, in microseconds since the epoch.
pub fn boot_time_us() -> Option<u64> {
    let mut tv = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    let mut len = std::mem::size_of::<libc::timeval>();
    // SAFETY: `tv` and `len` describe a writable buffer of `len` bytes.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.boottime".as_ptr(),
            (&raw mut tv).cast(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && tv.tv_sec > 0).then(|| tv.tv_sec as u64 * 1_000_000 + tv.tv_usec as u64)
}

/// Information about `pid`, or `None` if it doesn't exist or can't be read.
pub fn proc_info(pid: i32) -> Option<ProcInfo> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: `info` is valid for `size` bytes.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    // SAFETY: the kernel filled all `size` bytes.
    let info = unsafe { info.assume_init() };
    Some(ProcInfo {
        pid,
        ppid: info.pbi_ppid as i32,
        uid: info.pbi_uid,
        pgid: info.pbi_pgid as i32,
        start_us: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
        zombie: info.pbi_status == libc::SZOMB,
    })
}

/// The live descendants of `root`, children before their own: what an
/// agent started, wherever it put them, before they outlive it and are
/// handed to `launchd`.
///
/// A `root` of 1 or less is refused: every process descends from
/// `launchd`, and 0 and negative pids name groups, not processes.
pub fn descendants(root: i32) -> io::Result<Vec<ProcInfo>> {
    if root <= 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to list the descendants of pid {root}"),
        ));
    }
    // Zombies stay in the walk: a live process may hang below one its
    // parent hasn't reaped.
    let procs: Vec<ProcInfo> = all_pids()?
        .into_iter()
        .filter(|&pid| pid > 1)
        .filter_map(proc_info)
        .collect();
    let mut seen = vec![root];
    let mut found = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for p in procs.iter().filter(|p| p.ppid == parent) {
            if !seen.contains(&p.pid) {
                seen.push(p.pid);
                parents.push(p.pid);
                if !p.zombie {
                    found.push(*p);
                }
            }
        }
    }
    Ok(found)
}

/// Signals `stray`, found by [`descendants`], with `sig` if it is still
/// the same process: its whole group if it leads one. Signal 0 signals
/// nothing. Whether it was still there.
///
/// The process is checked by its start time just before the signal, as
/// [`signal_leftovers`] checks its own: a pid reused in between is the
/// one race left.
pub fn signal_stray(stray: &ProcInfo, sig: i32) -> bool {
    if stray.pid <= 1 {
        return false;
    }
    let Some(now) = proc_info(stray.pid)
        .filter(|p| p.start_us == stray.start_us && p.uid == stray.uid && !p.zombie)
    else {
        return false;
    };
    let target = if now.pgid == now.pid {
        -now.pid
    } else {
        now.pid
    };
    // SAFETY: no preconditions.
    unsafe { libc::kill(target, sig) == 0 }
}

/// Every pid on the system.
fn all_pids() -> io::Result<Vec<i32>> {
    // SAFETY: a null buffer asks for the number of pids.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    // Leave room for processes started since.
    let mut pids = vec![0i32; count as usize + 256];
    let size = (pids.len() * size_of::<i32>()) as i32;
    // SAFETY: `pids` is valid for `size` bytes.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    pids.truncate(n as usize);
    Ok(pids)
}

/// `KERN_ARGMAX`: the size of the largest `KERN_PROCARGS2` buffer.
fn argmax() -> io::Result<usize> {
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    let mut argmax: libc::c_int = 0;
    let mut len = size_of::<libc::c_int>();
    // SAFETY: `argmax` is valid for `len` bytes.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            (&raw mut argmax).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    usize::try_from(argmax).map_err(|_| io::Error::other("negative KERN_ARGMAX"))
}

/// Reads `pid`'s `KERN_PROCARGS2` buffer into `buf`, which must be
/// [`argmax`] bytes long, and returns the filled part.
fn procargs(pid: i32, buf: &mut [u8]) -> Option<&[u8]> {
    let mut len = buf.len();
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // SAFETY: `buf` is valid for `len` bytes.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0).then(|| &buf[..len])
}

/// Whether a `KERN_PROCARGS2` buffer's environment holds exactly `entry`
/// (`NAME=value`). Arguments never match, even if equal to `entry`.
///
/// Layout: native `i32` argc, the executable path and its NUL, NUL padding,
/// `argc` NUL-terminated arguments, then NUL-terminated environment entries
/// up to an empty one or the end of the buffer.
fn environ_contains(buf: &[u8], entry: &[u8]) -> bool {
    let Some((argc, rest)) = buf.split_first_chunk::<4>() else {
        return false;
    };
    let Ok(argc) = usize::try_from(i32::from_ne_bytes(*argc)) else {
        return false;
    };
    let mut strings = rest.split(|&b| b == 0);
    // The executable path, then its padding as empty strings.
    if strings.next().is_none() {
        return false;
    }
    let mut strings = strings.skip_while(|s| s.is_empty());
    for _ in 0..argc {
        if strings.next().is_none() {
            return false;
        }
    }
    strings.take_while(|s| !s.is_empty()).any(|s| s == entry)
}

/// SIGTERMs every process of this user on this boot that started no earlier
/// than `not_before_us` and either carries `CHASM_RUN_ID=<run_token>` in its
/// environment or belongs to `session`. An empty `run_token` matches no
/// environment. Pass a session only while its leader is alive, such as the
/// shim's own. Each process's start time is read again just before it is
/// signaled, so a pid reused in between is left alone. Does nothing if
/// `boot_uuid` is not the current boot. Returns the pids signaled.
pub fn terminate_leftovers(
    run_token: &str,
    session: Option<i32>,
    not_before_us: u64,
    boot_uuid: &str,
) -> io::Result<Vec<i32>> {
    signal_leftovers(run_token, session, not_before_us, boot_uuid, libc::SIGTERM)
}

/// [`terminate_leftovers`] with signal `sig`. Signal 0 signals nothing and
/// returns the pids that are left.
pub fn signal_leftovers(
    run_token: &str,
    session: Option<i32>,
    not_before_us: u64,
    boot_uuid: &str,
    sig: i32,
) -> io::Result<Vec<i32>> {
    if boot_session_uuid()? != boot_uuid {
        return Ok(Vec::new());
    }
    // SAFETY: no preconditions.
    let (uid, me) = unsafe { (libc::geteuid(), libc::getpid()) };
    let entry = format!("{}={run_token}", crate::session_dir::RUN_TOKEN_ENV);
    let mut buf = vec![0; argmax()?];
    let mut signaled = Vec::new();
    for pid in all_pids()? {
        if pid <= 1 || pid == me {
            continue;
        }
        let Some(info) = proc_info(pid) else { continue };
        if info.uid != uid || info.zombie || info.start_us < not_before_us {
            continue;
        }
        // SAFETY: no preconditions.
        let ours = session.is_some_and(|sid| unsafe { libc::getsid(pid) } == sid)
            || (!run_token.is_empty()
                && procargs(pid, &mut buf)
                    .is_some_and(|args| environ_contains(args, entry.as_bytes())));
        if ours
            && proc_info(pid).is_some_and(|again| again.start_us == info.start_us)
            // SAFETY: no preconditions.
            && unsafe { libc::kill(pid, sig) } == 0
        {
            signaled.push(pid);
        }
    }
    Ok(signaled)
}

/// The pids of the processes of the run whose child the shim recorded as
/// `child`, on this boot: the child while it is the process recorded, its
/// descendants, the processes in its session while it lives, and those
/// carrying the run's token, as [`signal_leftovers`] finds them. Signals
/// nothing.
pub fn run_members(child: &crate::session_dir::ChildInfo) -> io::Result<Vec<i32>> {
    if child.pid <= 1 || boot_session_uuid()? != child.boot_uuid {
        return Ok(Vec::new());
    }
    // Without its start time, a pid may name another process by now.
    let alive = child.start_us != 0
        && proc_info(child.pid).is_some_and(|p| !p.zombie && p.start_us == child.start_us);
    let mut pids = Vec::new();
    let mut session = None;
    if alive {
        pids.push(child.pid);
        pids.extend(descendants(child.pid)?.into_iter().map(|p| p.pid));
        // SAFETY: no preconditions.
        let sid = unsafe { libc::getsid(child.pid) };
        session = (sid > 1).then_some(sid);
    }
    if child.run_token.is_empty() {
        return Ok(pids);
    }
    pids.extend(signal_leftovers(
        &child.run_token,
        session,
        child.start_us,
        &child.boot_uuid,
        0,
    )?);
    pids.sort_unstable();
    pids.dedup();
    Ok(pids)
}

/// SIGTERMs the child's process group if its leader is alive with the pid,
/// group, owner and start time the shim recorded, so a reused pid or
/// group is never signaled.
pub fn signal_group(child: &crate::session_dir::ChildInfo) -> bool {
    signal_group_with(child, libc::SIGTERM)
}

/// [`signal_group`] with signal `sig`; signal 0 asks whether the leader is
/// still the process the shim started.
pub fn signal_group_with(child: &crate::session_dir::ChildInfo, sig: i32) -> bool {
    if child.pid <= 1 || child.pgid != child.pid || child.start_us == 0 {
        return false;
    }
    // SAFETY: no preconditions.
    let uid = unsafe { libc::geteuid() };
    proc_info(child.pid).is_some_and(|p| {
        p.uid == uid && !p.zombie && p.pgid == child.pgid && p.start_us == child.start_us
    })
        // SAFETY: no preconditions.
        && unsafe { libc::kill(-child.pgid, sig) } == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descendants_refuse_launchd_and_non_processes() {
        for root in [1, 0, -1, i32::MIN] {
            let err = descendants(root).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{root}");
        }
    }

    #[test]
    fn descendants_find_a_child() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let found = descendants(std::process::id() as i32).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(found.iter().any(|p| p.pid == child.id() as i32));
    }

    fn procargs2(exec: &str, pad: usize, args: &[&str], env: &[&str]) -> Vec<u8> {
        let mut buf = (args.len() as i32).to_ne_bytes().to_vec();
        buf.extend(exec.as_bytes());
        buf.extend(vec![0; 1 + pad]);
        for s in args.iter().chain(env) {
            buf.extend(s.as_bytes());
            buf.push(0);
        }
        buf
    }

    #[test]
    fn environ_matches_env_entries_only() {
        let entry = b"CHASM_RUN_ID=r1";
        let buf = procargs2("/bin/x", 3, &["x", "CHASM_RUN_ID=r1"], &["A=1"]);
        assert!(!environ_contains(&buf, entry), "argument must not match");
        let buf = procargs2("/bin/x", 0, &["x", ""], &["A=1", "CHASM_RUN_ID=r1"]);
        assert!(environ_contains(&buf, entry));
        let buf = procargs2("/bin/x", 2, &["x"], &["CHASM_RUN_ID=r10"]);
        assert!(!environ_contains(&buf, entry), "prefix must not match");
        let mut buf = procargs2("/bin/x", 2, &["x"], &["A=1", ""]);
        buf.extend(b"CHASM_RUN_ID=r1\0");
        assert!(
            !environ_contains(&buf, entry),
            "past the end of the environment"
        );
        assert!(!environ_contains(&[1, 0], entry));
        assert!(!environ_contains(
            &procargs2("/bin/x", 0, &["x", "y"], &[])[..12],
            entry
        ));
    }

    #[test]
    fn reads_own_process() {
        let info = proc_info(std::process::id() as i32).unwrap();
        assert!(!info.zombie && info.start_us > 0);
        // SAFETY: no preconditions.
        assert_eq!(info.uid, unsafe { libc::geteuid() });
        let uuid = boot_session_uuid().unwrap();
        assert_eq!(uuid.len(), 36, "{uuid}");
        assert!(all_pids().unwrap().contains(&info.pid));
    }

    #[test]
    fn reads_own_environment() {
        let path = std::env::var("PATH").unwrap();
        let mut buf = vec![0; argmax().unwrap()];
        let args = procargs(std::process::id() as i32, &mut buf).unwrap();
        assert!(environ_contains(args, format!("PATH={path}").as_bytes()));
        assert!(!environ_contains(args, b"PATH=/nowhere"));
    }
}
