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

use std::ffi::{CStr, OsStr};
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::unix::ffi::OsStrExt;
use std::time::{Duration, Instant};

use chasm_core::channel::{CHANNEL_ENV, ChannelPaths};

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

/// How long [`stop_trees`] gives processes to end before killing them.
pub const STOP_GRACE: Duration = Duration::from_secs(3);

/// How long [`stop_trees`] waits for killed processes to be gone.
const KILL_WAIT: Duration = Duration::from_secs(1);

/// A process [`stop_trees`] stops: `pid` while it is the process that
/// started at `start_us`, asked to end with `ask`.
#[derive(Clone, Copy, Debug)]
pub struct Stop {
    pub pid: i32,
    pub start_us: u64,
    pub ask: i32,
}

/// Stops each of `roots` that is still this user's process that started
/// then, with its descendants: none for which `spare` holds, nor any
/// below one. Each gets its root's `ask`, and those left after `grace`
/// SIGKILL, with what they started meanwhile. Every process is checked by
/// its start time just before each signal, so a pid reused meanwhile is
/// left alone; a root's descendants are only signalled if it is still the
/// same process once they are listed. Returns the pids of the roots found,
/// and of the processes still there after all.
pub fn stop_trees(
    roots: &[Stop],
    spare: impl Fn(&ProcInfo) -> bool,
    grace: Duration,
) -> io::Result<(Vec<i32>, Vec<i32>)> {
    // SAFETY: no preconditions.
    let uid = unsafe { libc::geteuid() };
    let same = |p: &ProcInfo| {
        proc_info(p.pid).is_some_and(|now| now.start_us == p.start_us && !now.zombie)
    };
    let table = user_table(uid)?;
    let mut found = Vec::new();
    let mut members: Vec<(ProcInfo, i32)> = Vec::new();
    for root in roots {
        let Some(info) = table
            .iter()
            .find(|p| p.pid == root.pid && p.start_us == root.start_us && !p.zombie)
            .filter(|p| p.pid > 1 && !spare(p))
        else {
            continue;
        };
        let tree = subtree(&table, info, &spare);
        if !same(info) {
            continue;
        }
        found.push(root.pid);
        for p in tree {
            if !members.iter().any(|(m, _)| m.pid == p.pid) {
                members.push((p, root.ask));
            }
        }
    }
    for (p, ask) in &members {
        signal_same(p, *ask);
    }
    let deadline = Instant::now() + grace;
    while members.iter().any(|(p, _)| same(p)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    // What those left started since.
    let table = user_table(uid)?;
    let left: Vec<ProcInfo> = members
        .iter()
        .map(|(p, _)| *p)
        .filter(|p| same(p))
        .collect();
    let mut doomed = left.clone();
    for p in &left {
        for q in subtree(&table, p, &spare) {
            if !doomed.iter().any(|d| d.pid == q.pid) {
                doomed.push(q);
            }
        }
    }
    for p in &doomed {
        signal_same(p, libc::SIGKILL);
    }
    let deadline = Instant::now() + KILL_WAIT;
    while doomed.iter().any(&same) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let survivors = doomed.iter().filter(|p| same(p)).map(|p| p.pid).collect();
    Ok((found, survivors))
}

/// This user's processes.
fn user_table(uid: u32) -> io::Result<Vec<ProcInfo>> {
    Ok(all_pids()?
        .into_iter()
        .filter(|&pid| pid > 1)
        .filter_map(proc_info)
        .filter(|p| p.uid == uid)
        .collect())
}

/// `root` and its live descendants in `table`, leaving out those `spare`
/// holds for and everything below them.
fn subtree(
    table: &[ProcInfo],
    root: &ProcInfo,
    spare: &impl Fn(&ProcInfo) -> bool,
) -> Vec<ProcInfo> {
    let mut tree = vec![*root];
    let mut parents = vec![root.pid];
    while let Some(parent) = parents.pop() {
        for p in table.iter().filter(|p| p.ppid == parent) {
            if tree.iter().any(|t| t.pid == p.pid) || spare(p) {
                continue;
            }
            parents.push(p.pid);
            tree.push(*p);
        }
    }
    tree.retain(|p| !p.zombie);
    tree
}

/// Whether process `pid` is this channel's: chasmd, one carrying the
/// channel in its environment or naming its data or runtime directory, or
/// one below such a process.
pub fn of_channel(paths: &ChannelPaths, pid: i32) -> bool {
    let me = std::process::id() as i32;
    let Ok(argmax) = argmax() else {
        return false;
    };
    let mut buf = vec![0; argmax];
    let mut pid = pid;
    // A bound, in case of a cycle in a stale table.
    for _ in 0..64 {
        if pid == me {
            return true;
        }
        if pid <= 1 {
            return false;
        }
        if procargs(pid, &mut buf)
            .and_then(split_procargs)
            .is_some_and(|(args, env)| marks_channel(paths, &args, &env))
        {
            return true;
        }
        let Some(info) = proc_info(pid) else {
            return false;
        };
        pid = info.ppid;
    }
    false
}

/// Whether a process with `args` and `env` is one of `paths`' channel's.
fn marks_channel(paths: &ChannelPaths, args: &[&[u8]], env: &[&[u8]]) -> bool {
    let entry = format!("{CHANNEL_ENV}={}", paths.channel);
    // `/tmp` and `/var` are `/private/tmp` and `/private/var`.
    let unprivate =
        |path: &[u8]| -> Vec<u8> { path.strip_prefix(b"/private").unwrap_or(path).to_vec() };
    let dirs = [
        unprivate(paths.data_dir.as_os_str().as_bytes()),
        unprivate(paths.runtime_dir.as_os_str().as_bytes()),
    ];
    let inside = |arg: &[u8]| {
        let arg = unprivate(arg);
        dirs.iter().any(|dir| {
            arg.strip_prefix(dir.as_slice())
                .is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
        })
    };
    env.contains(&entry.as_bytes()) || args.iter().any(|a| inside(a))
}

/// The value of `name` in process `pid`'s environment, if it can be
/// read: macOS withholds that of its platform binaries.
pub fn env_var(pid: i32, name: &str) -> Option<String> {
    let mut buf = vec![0; argmax().ok()?];
    let (_, env) = procargs(pid, &mut buf).and_then(split_procargs)?;
    env.iter().find_map(|entry| {
        let value = entry.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
        Some(String::from_utf8_lossy(value).into_owned())
    })
}

/// The executable process `pid` runs.
pub fn exe_path(pid: i32) -> Option<std::path::PathBuf> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is valid for its length.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(std::path::PathBuf::from(OsStr::from_bytes(&buf)))
}

/// Every pid on the system.
pub(crate) fn all_pids() -> io::Result<Vec<i32>> {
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
pub(crate) fn argmax() -> io::Result<usize> {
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
pub(crate) fn procargs(pid: i32, buf: &mut [u8]) -> Option<&[u8]> {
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
    split_procargs(buf).is_some_and(|(_, env)| env.contains(&entry))
}

/// A process's arguments and environment entries.
pub(crate) type ArgsEnv<'a> = (Vec<&'a [u8]>, Vec<&'a [u8]>);

/// The arguments and environment entries of a `KERN_PROCARGS2` buffer laid
/// out as [`environ_contains`] describes, or `None` if it is cut short
/// before the last argument.
pub(crate) fn split_procargs(buf: &[u8]) -> Option<ArgsEnv<'_>> {
    let (argc, rest) = buf.split_first_chunk::<4>()?;
    let argc = usize::try_from(i32::from_ne_bytes(*argc)).ok()?;
    let mut strings = rest.split(|&b| b == 0);
    // The executable path, then its padding as empty strings.
    strings.next()?;
    let mut strings = strings.skip_while(|s| s.is_empty());
    let mut args = Vec::with_capacity(argc.min(64));
    for _ in 0..argc {
        args.push(strings.next()?);
    }
    Some((args, strings.take_while(|s| !s.is_empty()).collect()))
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

/// This user's live processes of the channel of `paths`, other than this
/// process and its ancestors: those with `CHASM_CHANNEL=<channel>` in their
/// environment or an argument inside the channel's data or runtime
/// directory (a shim names its run directory), the members of the runs its
/// `child.json` records name as [`run_members`] finds them, and the
/// descendants and, for session leaders, sessions' members of all those.
/// The latter cover the shims' children and what they started, whose
/// environment macOS may withhold.
pub fn channel_processes(paths: &ChannelPaths) -> io::Result<Vec<ProcInfo>> {
    // SAFETY: no preconditions.
    let uid = unsafe { libc::geteuid() };
    let procs: Vec<ProcInfo> = all_pids()?
        .into_iter()
        .filter(|&pid| pid > 1)
        .filter_map(proc_info)
        .filter(|p| p.uid == uid)
        .collect();
    let mut spared = vec![std::process::id() as i32];
    while let Some(parent) = procs
        .iter()
        .find(|p| p.pid == *spared.last().unwrap())
        .map(|p| p.ppid)
        .filter(|&ppid| ppid > 1 && !spared.contains(&ppid))
    {
        spared.push(parent);
    }
    let mut buf = vec![0; argmax()?];
    let mut found: Vec<i32> = Vec::new();
    for p in procs
        .iter()
        .filter(|p| !p.zombie && !spared.contains(&p.pid))
    {
        let Some((args, env)) = procargs(p.pid, &mut buf).and_then(split_procargs) else {
            continue;
        };
        if marks_channel(paths, &args, &env) {
            found.push(p.pid);
        }
    }
    let runs = std::fs::read_dir(paths.data_dir.join(crate::SESSIONS_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|session| std::fs::read_dir(session.path().join(crate::RUNS_DIR)))
        .flatten()
        .flatten();
    for run in runs {
        if let Ok(Some(child)) = crate::session_dir::read_json::<crate::session_dir::ChildInfo>(
            &run.path(),
            crate::session_dir::CHILD,
        ) {
            found.extend(run_members(&child)?);
        }
    }
    // SAFETY: no preconditions.
    let sid = |pid: i32| unsafe { libc::getsid(pid) };
    let sids: Vec<(i32, i32)> = procs.iter().map(|p| (p.pid, sid(p.pid))).collect();
    // Zombies stay in the walk: a live process may hang below one its
    // parent hasn't reaped.
    loop {
        let before = found.len();
        let sessions: Vec<i32> = sids
            .iter()
            .filter(|(pid, sid)| pid == sid && found.contains(pid))
            .map(|&(pid, _)| pid)
            .collect();
        for (p, &(_, sid)) in procs.iter().zip(&sids) {
            if !found.contains(&p.pid) && (found.contains(&p.ppid) || sessions.contains(&sid)) {
                found.push(p.pid);
            }
        }
        if found.len() == before {
            break;
        }
    }
    Ok(procs
        .into_iter()
        .filter(|p| !p.zombie && found.contains(&p.pid) && !spared.contains(&p.pid))
        .collect())
}

/// Ends every process of the channel of `paths`, as [`channel_processes`]
/// finds them, then removes its runtime directory: what a test that ran
/// chasmd or shims on a channel of its own does when it ends, passed or
/// not. They are all stopped first, so none starts another before the
/// rest are found, then killed, and looked for again until none are left.
/// Fails, keeping the directory, if that takes longer than `timeout`.
pub fn end_channel(paths: &ChannelPaths, timeout: Duration) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let mut stopped: Vec<ProcInfo> = Vec::new();
        let mut failed = None;
        loop {
            let found = match channel_processes(paths) {
                Ok(found) => found,
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            };
            let new: Vec<ProcInfo> = found
                .into_iter()
                .filter(|p| {
                    !stopped
                        .iter()
                        .any(|s| s.pid == p.pid && s.start_us == p.start_us)
                })
                .collect();
            if new.is_empty() {
                break;
            }
            for p in &new {
                signal_same(p, libc::SIGSTOP);
            }
            stopped.extend(new);
            if Instant::now() > deadline {
                break;
            }
        }
        // Whatever happened, nothing stays stopped.
        for p in &stopped {
            signal_same(p, libc::SIGKILL);
        }
        if let Some(e) = failed {
            return Err(e);
        }
        if stopped.is_empty() {
            break;
        }
        loop {
            let left: Vec<i32> = stopped
                .iter()
                .filter(|p| signal_same(p, 0))
                .map(|p| p.pid)
                .collect();
            if left.is_empty() {
                break;
            }
            if Instant::now() > deadline {
                return Err(io::Error::other(format!(
                    "processes of channel {} outlived SIGKILL: {left:?}",
                    paths.channel
                )));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if Instant::now() > deadline {
            return Err(io::Error::other(format!(
                "processes of channel {} kept starting for {timeout:?}",
                paths.channel
            )));
        }
    }
    match std::fs::remove_dir_all(&paths.runtime_dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Ends its channel with [`end_channel`] when dropped, as a test that runs
/// chasmd or shims on a channel of its own does whether it passes or
/// panics. Processes outliving that fail a test that hasn't already.
pub struct ChannelGuard(pub ChannelPaths);

impl Drop for ChannelGuard {
    fn drop(&mut self) {
        if let Err(e) = end_channel(&self.0, Duration::from_secs(30)) {
            if std::thread::panicking() {
                eprintln!("ending channel {}: {e}", self.0.channel);
            } else {
                panic!("ending channel {}: {e}", self.0.channel);
            }
        }
    }
}

/// Signals `p` with `sig` if it is still the same live process. Signal 0
/// signals nothing. Whether it was still there.
fn signal_same(p: &ProcInfo, sig: i32) -> bool {
    p.pid > 1
        && proc_info(p.pid).is_some_and(|now| now.start_us == p.start_us && !now.zombie)
        // SAFETY: no preconditions.
        && unsafe { libc::kill(p.pid, sig) } == 0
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

    /// A shell that ignores SIGTERM, with a child; its pid.
    fn stubborn() -> i32 {
        let out = std::process::Command::new("sh")
            .args([
                "-c",
                "sh -c 'trap \"\" TERM; sleep 30 & wait' >/dev/null 2>&1 & echo $!",
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    }

    fn gone(p: &ProcInfo) -> bool {
        (0..100).any(|_| {
            let there =
                proc_info(p.pid).is_some_and(|now| now.start_us == p.start_us && !now.zombie);
            if there {
                std::thread::sleep(Duration::from_millis(20));
            }
            !there
        })
    }

    fn with_child(pid: i32) -> (ProcInfo, ProcInfo) {
        for _ in 0..100 {
            if let Some(kid) = descendants(pid).unwrap().first() {
                return (proc_info(pid).unwrap(), *kid);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no child of {pid}");
    }

    #[test]
    fn a_tree_is_stopped_only_if_it_is_the_process_that_started_then() {
        let (root, kid) = with_child(stubborn());
        let stop = |start_us| Stop {
            pid: root.pid,
            start_us,
            ask: libc::SIGTERM,
        };
        let (found, _) = stop_trees(&[stop(root.start_us + 1)], |_| false, STOP_GRACE).unwrap();
        assert!(found.is_empty(), "another start time");
        let spared = |p: &ProcInfo| p.pid == root.pid;
        let (found, _) = stop_trees(&[stop(root.start_us)], spared, STOP_GRACE).unwrap();
        assert!(found.is_empty(), "spared");
        assert!(proc_info(root.pid).is_some_and(|p| !p.zombie), "left alone");
        let began = Instant::now();
        let (found, left) = stop_trees(
            &[stop(root.start_us)],
            |_| false,
            Duration::from_millis(300),
        )
        .unwrap();
        assert_eq!(found, [root.pid]);
        assert!(left.is_empty(), "{left:?}");
        assert!(
            began.elapsed() >= Duration::from_millis(300),
            "it ignored TERM"
        );
        assert!(
            gone(&root) && gone(&kid),
            "killed after the grace, with its child"
        );
        let (found, _) = stop_trees(&[stop(root.start_us)], |_| false, STOP_GRACE).unwrap();
        assert!(found.is_empty(), "gone");
    }

    #[test]
    fn what_is_spared_keeps_what_runs_below_it() {
        let (root, kid) = with_child(stubborn());
        let stop = Stop {
            pid: root.pid,
            start_us: root.start_us,
            ask: libc::SIGKILL,
        };
        let spared = |p: &ProcInfo| p.pid == kid.pid;
        let (found, _) = stop_trees(&[stop], spared, STOP_GRACE).unwrap();
        assert_eq!(found, [root.pid]);
        assert!(gone(&root));
        let kept = proc_info(kid.pid).is_some_and(|p| p.start_us == kid.start_us && !p.zombie);
        // SAFETY: the sleep this test started, checked by start time above.
        unsafe { libc::kill(kid.pid, libc::SIGKILL) };
        assert!(kept, "the spared child runs on");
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

    #[test]
    fn a_guard_ends_its_channel_when_a_test_panics() {
        use chasm_core::channel::Channel;
        use std::process::Command;

        let home = tempfile::tempdir().unwrap();
        // SAFETY: no preconditions.
        let uid = unsafe { libc::geteuid() };
        let channel = Channel::parse(&format!("test-{}-guard", std::process::id())).unwrap();
        let paths = ChannelPaths::new(channel, home.path(), uid);
        // Ends what the test leaves if it fails before its own guard does.
        let _cleanup = ChannelGuard(paths.clone());
        paths.ensure_shim_socket_dir().unwrap();
        // As a shim names its run directory: a process of the channel,
        // with a child of its own that names nothing.
        let run = paths.data_dir.join("sessions/s/runs/1");
        std::fs::create_dir_all(&run).unwrap();
        let mut shim = Command::new("/bin/sh")
            .args(["-c", "sleep 600 & echo $! > \"$0.child\"; wait"])
            .arg(&run)
            .spawn()
            .unwrap();
        let mut other = Command::new("sleep").arg("600").spawn().unwrap();
        let other_pid = other.id();
        let _other = Killed(&mut other);
        let child_file = run.with_extension("child");
        let deadline = Instant::now() + Duration::from_secs(30);
        let child: i32 = loop {
            if let Some(pid) = std::fs::read_to_string(&child_file)
                .ok()
                .and_then(|s| s.trim().parse().ok())
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "no child");
            std::thread::sleep(Duration::from_millis(10));
        };
        let found: Vec<i32> = channel_processes(&paths)
            .unwrap()
            .iter()
            .map(|p| p.pid)
            .collect();
        assert!(found.contains(&(shim.id() as i32)), "{found:?}");
        assert!(found.contains(&child), "{found:?}");
        assert!(!found.contains(&(other_pid as i32)), "{found:?}");

        let guarded = paths.clone();
        let unwound = std::panic::catch_unwind(move || {
            let _end = ChannelGuard(guarded);
            panic!("a failing test");
        });
        assert!(unwound.is_err());
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(shim.wait().unwrap().signal(), Some(libc::SIGKILL));
        let deadline = Instant::now() + Duration::from_secs(30);
        while proc_info(child).is_some_and(|p| !p.zombie) {
            assert!(Instant::now() < deadline, "the child outlived the guard");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!paths.runtime_dir.exists());
        assert!(channel_processes(&paths).unwrap().is_empty());
        assert!(
            signal_same(&proc_info(other_pid as i32).unwrap(), 0),
            "another process was ended"
        );
    }

    /// Kills and reaps its child when dropped.
    struct Killed<'a>(&'a mut std::process::Child);

    impl Drop for Killed<'_> {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
