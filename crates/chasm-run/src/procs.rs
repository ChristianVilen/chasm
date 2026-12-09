//! Process queries for the boot check and leftover cleanup.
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
//!   globally unique token, read back from its environment. This also
//!   finds descendants that called `setsid`, but macOS withholds the
//!   environment of platform binaries (`/bin/sleep`, `/bin/zsh`) even from
//!   the same user.

use std::io;
use std::os::unix::ffi::OsStrExt;
use std::time::{Duration, Instant};

use chasm_core::channel::{CHANNEL_ENV, ChannelPaths};

use crate::os;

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

/// An ID that changes on every boot.
pub fn boot_session_uuid() -> io::Result<String> {
    os::boot_session_uuid()
}

/// When this boot started, in microseconds since the epoch.
pub fn boot_time_us() -> Option<u64> {
    os::boot_time_us()
}

/// Information about `pid`, or `None` if it doesn't exist or can't be read.
pub fn proc_info(pid: i32) -> Option<ProcInfo> {
    os::proc(pid).map(|p| ProcInfo {
        pid,
        ppid: p.ppid,
        uid: p.uid,
        pgid: p.pgid,
        start_us: p.start_us,
        zombie: p.zombie,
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
    let procs: Vec<ProcInfo> = os::all_pids()?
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
    Ok(os::all_pids()?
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
    let Ok(mut buf) = os::ArgsBuf::new() else {
        return false;
    };
    let mut pid = pid;
    // A bound, in case of a cycle in a stale table.
    for _ in 0..64 {
        if pid == me {
            return true;
        }
        if pid <= 1 {
            return false;
        }
        if buf
            .read(pid)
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
    let mut buf = os::ArgsBuf::new().ok()?;
    let (_, env) = buf.read(pid)?;
    env.iter().find_map(|entry| {
        let value = entry.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
        Some(String::from_utf8_lossy(value).into_owned())
    })
}

/// The executable process `pid` runs.
pub fn exe_path(pid: i32) -> Option<std::path::PathBuf> {
    os::exe_path(pid)
}

/// A process's arguments and environment entries.
pub(crate) type ArgsEnv<'a> = (Vec<&'a [u8]>, Vec<&'a [u8]>);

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
    let mut buf = os::ArgsBuf::new()?;
    let mut signaled = Vec::new();
    for pid in os::all_pids()? {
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
                && buf
                    .read(pid)
                    .is_some_and(|(_, env)| env.contains(&entry.as_bytes())));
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
/// environment macOS may withhold. Only processes started at
/// `not_before_us` or later are read for marks of the channel: reading
/// one is most of what a scan costs, and on macOS under load a scan of
/// every process takes a fifth of a second.
pub fn channel_processes(paths: &ChannelPaths, not_before_us: u64) -> io::Result<Vec<ProcInfo>> {
    // SAFETY: no preconditions.
    let uid = unsafe { libc::geteuid() };
    let procs: Vec<ProcInfo> = os::all_pids()?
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
    let mut buf = os::ArgsBuf::new()?;
    let mut found: Vec<i32> = Vec::new();
    for p in procs
        .iter()
        .filter(|p| !p.zombie && p.start_us >= not_before_us && !spared.contains(&p.pid))
    {
        let Some((args, env)) = buf.read(p.pid) else {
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
pub fn end_channel(paths: &ChannelPaths, not_before_us: u64, timeout: Duration) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let mut stopped: Vec<ProcInfo> = Vec::new();
        let mut failed = None;
        loop {
            let found = match channel_processes(paths, not_before_us) {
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
/// Its channel's processes start after the guard: older ones are only
/// found below or in the session of one of those.
pub struct ChannelGuard {
    paths: ChannelPaths,
    not_before_us: u64,
}

impl ChannelGuard {
    pub fn new(paths: ChannelPaths) -> Self {
        // A margin for start times Linux records to the boot's whole second.
        const MARGIN: Duration = Duration::from_secs(5);
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .saturating_sub(MARGIN);
        Self {
            paths,
            not_before_us: since.as_micros() as u64,
        }
    }
}

impl Drop for ChannelGuard {
    fn drop(&mut self) {
        if let Err(e) = end_channel(&self.paths, self.not_before_us, Duration::from_secs(30)) {
            if std::thread::panicking() {
                eprintln!("ending channel {}: {e}", self.paths.channel);
            } else {
                panic!("ending channel {}: {e}", self.paths.channel);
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
        assert!(os::all_pids().unwrap().contains(&info.pid));
    }

    #[test]
    fn reads_own_environment() {
        let path = std::env::var("PATH").unwrap();
        let mut buf = os::ArgsBuf::new().unwrap();
        let (args, env) = buf.read(std::process::id() as i32).unwrap();
        assert!(!args.is_empty());
        assert!(env.contains(&format!("PATH={path}").as_bytes()));
        assert!(!env.contains(&&b"PATH=/nowhere"[..]));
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
        let _cleanup = ChannelGuard::new(paths.clone());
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
        let found: Vec<i32> = channel_processes(&paths, 0)
            .unwrap()
            .iter()
            .map(|p| p.pid)
            .collect();
        assert!(found.contains(&(shim.id() as i32)), "{found:?}");
        assert!(found.contains(&child), "{found:?}");
        assert!(!found.contains(&(other_pid as i32)), "{found:?}");

        let guarded = paths.clone();
        let unwound = std::panic::catch_unwind(move || {
            let _end = ChannelGuard::new(guarded);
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
        assert!(channel_processes(&paths, 0).unwrap().is_empty());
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
