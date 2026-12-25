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
//!
//! An app opened with macOS's `open` carries the token too, as `open`
//! passes on its environment, but it is the user's and outlives the run,
//! with its helper processes. launchd starts each app in a coalition of its
//! own, which its descendants can't leave, so a process carrying the token
//! outside the run's coalition is such an app's ([`Carrier::opened`]).
//! Neither the parent, which a daemon's is `launchd` too, nor the
//! responsible process, which a process becomes itself once the one
//! responsible for it is gone, tells them apart.

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::time::{Duration, Instant};

use chasm_core::channel::{CHANNEL_ENV, ChannelPaths};

use crate::os;
use crate::sample::{self, Proc};

/// An ID that changes on every boot.
pub fn boot_session_uuid() -> io::Result<String> {
    os::boot_session_uuid()
}

/// When this boot started, in microseconds since the epoch.
pub fn boot_time_us() -> Option<u64> {
    os::boot_time_us()
}

/// Lower bound on the recorded start of a process launched after a wall
/// clock timestamp. Allow one second for coarse timestamps, including
/// Linux's whole-second boot time. Linux also rounds uptime down to ticks.
/// Its boot time is also the one pinned for the boot, which start times
/// fall behind the wall clock by whenever that is stepped forward, so the
/// bound is moved back by as much.
pub fn earliest_start_us(wall_us: u64) -> u64 {
    earliest_start_after(wall_us, clock_stepped_us())
}

/// When a process whose recorded start is `start_us` started by the wall
/// clock, in Unix milliseconds, to compare with other times of day. Two
/// starts compare as recorded.
pub fn started_wall_ms(start_us: u64) -> i64 {
    ((start_us + clock_stepped_us()) / 1000) as i64
}

/// How far the wall clock is ahead of recorded starts.
fn clock_stepped_us() -> u64 {
    #[cfg(target_os = "linux")]
    let stepped_us = os::clock_stepped_us();
    #[cfg(not(target_os = "linux"))]
    let stepped_us = 0;
    stepped_us
}

/// [`earliest_start_us`] with the wall clock `stepped_us` ahead of the
/// start times.
fn earliest_start_after(wall_us: u64, stepped_us: u64) -> u64 {
    let earliest = wall_us.saturating_sub(1_000_000 + stepped_us);
    #[cfg(target_os = "linux")]
    let earliest = os::floor_to_tick_us(earliest);
    earliest
}

/// The live descendants of `root`, children before their own: what an
/// agent started, wherever it put them, before they outlive it and are
/// handed to `launchd`.
///
/// A `root` of 1 or less is refused: every process descends from
/// `launchd`, and 0 and negative pids name groups, not processes.
pub fn descendants(root: i32) -> io::Result<Vec<Proc>> {
    if root <= 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to list the descendants of pid {root}"),
        ));
    }
    // Zombies stay in the walk: a live process may hang below one its
    // parent hasn't reaped.
    Ok(descendants_in(&sample::processes()?, root))
}

/// The live descendants of `root` among `procs`, as [`descendants`] finds
/// them.
fn descendants_in(procs: &[Proc], root: i32) -> Vec<Proc> {
    let mut seen = HashSet::from([root]);
    let mut found = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for p in procs.iter().filter(|p| p.ppid == parent) {
            if seen.insert(p.pid) {
                parents.push(p.pid);
                if !p.zombie {
                    found.push(p.clone());
                }
            }
        }
    }
    found
}

/// Signals `stray`, found by [`descendants`], with `sig` if it is still
/// the same process: its whole group if it leads one. Signal 0 signals
/// nothing. Whether it was still there.
///
/// The process is checked by its start time just before the signal, as
/// [`signal_leftovers`] checks its own: a pid reused in between is the
/// one race left.
pub fn signal_stray(stray: &Proc, sig: i32) -> bool {
    if stray.pid <= 1 {
        return false;
    }
    let Some(now) = sample::proc(stray.pid)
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
    spare: impl Fn(&Proc) -> bool,
    grace: Duration,
) -> io::Result<(Vec<i32>, Vec<i32>)> {
    // SAFETY: no preconditions.
    let uid = unsafe { libc::geteuid() };
    let same =
        |p: &Proc| sample::proc(p.pid).is_some_and(|now| now.start_us == p.start_us && !now.zombie);
    let table = user_table(uid)?;
    let mut found = Vec::new();
    let mut members: Vec<(Proc, i32)> = Vec::new();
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
    let left: Vec<Proc> = members
        .iter()
        .map(|(p, _)| p.clone())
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
fn user_table(uid: u32) -> io::Result<Vec<Proc>> {
    Ok(sample::processes()?
        .into_iter()
        .filter(|p| p.uid == uid)
        .collect())
}

/// `root` and its live descendants in `table`, leaving out those `spare`
/// holds for and everything below them.
fn subtree(table: &[Proc], root: &Proc, spare: &impl Fn(&Proc) -> bool) -> Vec<Proc> {
    let mut tree = vec![root.clone()];
    let mut parents = vec![root.pid];
    while let Some(parent) = parents.pop() {
        for p in table.iter().filter(|p| p.ppid == parent) {
            if tree.iter().any(|t| t.pid == p.pid) || spare(p) {
                continue;
            }
            parents.push(p.pid);
            tree.push(p.clone());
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
        let Some(info) = sample::proc(pid) else {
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
/// environment or belongs to `session`, but for apps macOS opened and their
/// helpers, told by `coalition`, the run's [`sample::coalition`]. Without
/// it only what shares a coalition with a running app is spared, so a helper
/// that outlived its app is signaled. An empty `run_token` matches no
/// environment. Pass a session only while its leader is alive, such as the
/// shim's own. Each process's start time is read again just before it is
/// signaled, so a pid reused in between is left alone. Does nothing if
/// `boot_uuid` is not the current boot. Returns the pids signaled.
pub fn terminate_leftovers(
    run_token: &str,
    session: Option<i32>,
    coalition: Option<u64>,
    not_before_us: u64,
    boot_uuid: &str,
) -> io::Result<Vec<i32>> {
    signal_leftovers(
        run_token,
        session,
        coalition,
        not_before_us,
        boot_uuid,
        libc::SIGTERM,
    )
}

/// [`terminate_leftovers`] with signal `sig`. Signal 0 signals nothing and
/// returns the pids that are left.
pub fn signal_leftovers(
    run_token: &str,
    session: Option<i32>,
    coalition: Option<u64>,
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
    let mut found: Vec<Proc> = Vec::new();
    let mut carriers = Vec::new();
    for pid in os::all_pids()? {
        let Some(info) = sample::proc(pid) else {
            continue;
        };
        if !leftover_candidate(&info, uid, me, not_before_us) {
            continue;
        }
        // SAFETY: no preconditions.
        let sid = unsafe { libc::getsid(pid) };
        if session == Some(sid) {
            found.push(info);
        } else if !run_token.is_empty()
            && let Some((_, env)) = buf.read(pid)
            && env.contains(&entry.as_bytes())
        {
            let app = is_opened_app(&info, sid, &env);
            carriers.push(Carrier::new(info, app));
        }
    }
    found.extend(without_opened(carriers, coalition));
    Ok(found
        .iter()
        .filter(|p| signal_same(p, sig))
        .map(|p| p.pid)
        .collect())
}

/// A process carrying a run's token, outside its session.
struct Carrier {
    proc: Proc,
    /// Its [`sample::coalition`].
    coalition: Option<u64>,
    /// [`is_opened_app`].
    app: bool,
}

impl Carrier {
    fn new(proc: Proc, app: bool) -> Self {
        Self {
            coalition: sample::coalition(proc.pid),
            proc,
            app,
        }
    }

    /// Whether it is an app macOS opened or one's helper: it is outside the
    /// coalition `run` of the run. Where either isn't known, whether it is
    /// such an app itself, or in the coalition of one, as `apps` lists them.
    fn opened(&self, run: Option<u64>, apps: &HashSet<u64>) -> bool {
        match (self.coalition, run) {
            (Some(own), Some(run)) => own != run,
            (Some(own), None) => self.app || apps.contains(&own),
            (None, _) => self.app,
        }
    }
}

/// The processes of `carriers`, those of one run whose coalition is `run`,
/// that aren't [`Carrier::opened`].
fn without_opened(carriers: Vec<Carrier>, run: Option<u64>) -> Vec<Proc> {
    let apps: HashSet<u64> = (carriers.iter())
        .filter(|c| c.app)
        .filter_map(|c| c.coalition)
        .collect();
    (carriers.into_iter())
        .filter(|c| !c.opened(run, &apps))
        .map(|c| c.proc)
        .collect()
}

/// Whether `p`, in session `sid` with environment `env`, is an app launchd
/// started, though not whether it is one's helper: launchd names the app's
/// job in its environment, and starts it in its own session. A process may
/// inherit the name, but one below a shim is never in that session.
fn is_opened_app(p: &Proc, sid: i32, env: &[&[u8]]) -> bool {
    cfg!(target_os = "macos")
        && p.ppid == 1
        && sid == 1
        && (env.iter()).any(|e| e.starts_with(b"XPC_SERVICE_NAME=application."))
}

/// Whether `p` may be a leftover of a run: a live process of `uid`, other
/// than `me`, that started at `not_before_us` or later.
fn leftover_candidate(p: &Proc, uid: u32, me: i32, not_before_us: u64) -> bool {
    p.pid > 1 && p.pid != me && p.uid == uid && !p.zombie && p.start_us >= not_before_us
}

/// The pids of the processes of the run whose child the shim recorded as
/// `child`, on this boot: the child while it is the process recorded, its
/// descendants, the processes in its session while it lives, and those
/// carrying the run's token, as [`signal_leftovers`] finds them, so no app
/// macOS opened for it. Signals nothing.
pub fn run_members(child: &crate::session_dir::ChildInfo) -> io::Result<Vec<i32>> {
    Scan::new(None)?.run_members(child)
}

/// What a process's arguments and environment say about it.
struct Marks {
    /// It marks the channel, as [`marks_channel`] says.
    channel: bool,
    /// Its `CHASM_RUN_ID=<token>` environment entries.
    run_ids: Vec<Vec<u8>>,
    /// [`is_opened_app`].
    app: bool,
}

/// The process table, and what is read from processes, read once for as
/// many queries about runs and the channel as are made of it.
struct Scan<'a> {
    /// The channel [`Scan::marks`] checks for, if any.
    paths: Option<&'a ChannelPaths>,
    procs: Vec<Proc>,
    /// The session of each process in `procs`.
    sids: HashMap<i32, i32>,
    buf: os::ArgsBuf,
    /// What each process asked about has, or `None` if its arguments and
    /// environment can't be read.
    marks: HashMap<i32, Option<Marks>>,
}

impl<'a> Scan<'a> {
    fn new(paths: Option<&'a ChannelPaths>) -> io::Result<Self> {
        let procs = sample::processes()?;
        let sids = procs
            .iter()
            // SAFETY: no preconditions.
            .map(|p| (p.pid, unsafe { libc::getsid(p.pid) }))
            .collect();
        Ok(Self {
            paths,
            procs,
            sids,
            buf: os::ArgsBuf::new()?,
            marks: HashMap::new(),
        })
    }

    /// The marks of `p`, read the first time it is asked about.
    fn marks(&mut self, p: &Proc) -> Option<&Marks> {
        let Self {
            paths,
            buf,
            marks,
            sids,
            ..
        } = self;
        marks
            .entry(p.pid)
            .or_insert_with(|| {
                let (args, env) = buf.read(p.pid)?;
                let prefix = format!("{}=", crate::session_dir::RUN_TOKEN_ENV);
                Some(Marks {
                    channel: paths.is_some_and(|paths| marks_channel(paths, &args, &env)),
                    run_ids: env
                        .iter()
                        .filter(|e| e.starts_with(prefix.as_bytes()))
                        .map(|e| e.to_vec())
                        .collect(),
                    app: is_opened_app(p, sids.get(&p.pid).copied().unwrap_or(0), &env),
                })
            })
            .as_ref()
    }

    /// [`run_members`] over this table.
    fn run_members(&mut self, child: &crate::session_dir::ChildInfo) -> io::Result<Vec<i32>> {
        if child.pid <= 1 || boot_session_uuid()? != child.boot_uuid {
            return Ok(Vec::new());
        }
        // Without its start time, a pid may name another process by now.
        let alive = child.start_us != 0
            && self
                .procs
                .iter()
                .any(|p| p.pid == child.pid && !p.zombie && p.start_us == child.start_us);
        let mut pids = Vec::new();
        let mut session = None;
        if alive {
            pids.push(child.pid);
            pids.extend(
                descendants_in(&self.procs, child.pid)
                    .into_iter()
                    .map(|p| p.pid),
            );
            // SAFETY: no preconditions.
            let sid = unsafe { libc::getsid(child.pid) };
            session = (sid > 1).then_some(sid);
        }
        if child.run_token.is_empty() && session.is_none() {
            return Ok(pids);
        }
        // SAFETY: no preconditions.
        let (uid, me) = unsafe { (libc::geteuid(), libc::getpid()) };
        let entry = format!("{}={}", crate::session_dir::RUN_TOKEN_ENV, child.run_token);
        let candidates: Vec<Proc> = self
            .procs
            .iter()
            .filter(|p| leftover_candidate(p, uid, me, child.start_us))
            .cloned()
            .collect();
        let mut carriers = Vec::new();
        for p in candidates {
            if session.is_some_and(|sid| self.sids.get(&p.pid) == Some(&sid)) {
                pids.push(p.pid);
            } else if !child.run_token.is_empty()
                && let Some(marks) = self.marks(&p)
                && marks.run_ids.iter().any(|e| e == entry.as_bytes())
            {
                let app = marks.app;
                carriers.push(Carrier::new(p, app));
            }
        }
        let coalition =
            (child.coalition).or_else(|| alive.then(|| sample::coalition(child.pid)).flatten());
        pids.extend(
            without_opened(carriers, coalition)
                .into_iter()
                .map(|p| p.pid),
        );
        pids.sort_unstable();
        pids.dedup();
        Ok(pids)
    }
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
    sample::proc(child.pid).is_some_and(|p| {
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
pub fn channel_processes(paths: &ChannelPaths, not_before_us: u64) -> io::Result<Vec<Proc>> {
    // SAFETY: no preconditions.
    let uid = unsafe { libc::geteuid() };
    // One table and one read of each process's arguments serve the channel
    // and every run.
    let mut scan = Scan::new(Some(paths))?;
    let mine: Vec<Proc> = scan
        .procs
        .iter()
        .filter(|p| p.uid == uid)
        .cloned()
        .collect();
    let parent_of: HashMap<i32, i32> = mine.iter().map(|p| (p.pid, p.ppid)).collect();
    let mut spared = HashSet::from([std::process::id() as i32]);
    let mut last = std::process::id() as i32;
    while let Some(parent) = parent_of
        .get(&last)
        .copied()
        .filter(|&ppid| ppid > 1 && !spared.contains(&ppid))
    {
        spared.insert(parent);
        last = parent;
    }
    let mut found: HashSet<i32> = HashSet::new();
    for p in mine
        .iter()
        .filter(|p| !p.zombie && p.start_us >= not_before_us && !spared.contains(&p.pid))
    {
        if scan.marks(p).is_some_and(|m| m.channel) {
            found.insert(p.pid);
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
            found.extend(scan.run_members(&child)?);
        }
    }
    // Zombies stay in the walk: a live process may hang below one its
    // parent hasn't reaped.
    loop {
        let before = found.len();
        let sessions: HashSet<i32> = mine
            .iter()
            .filter(|p| found.contains(&p.pid) && scan.sids.get(&p.pid) == Some(&p.pid))
            .map(|p| p.pid)
            .collect();
        for p in &mine {
            let in_session = scan
                .sids
                .get(&p.pid)
                .is_some_and(|sid| sessions.contains(sid));
            if !found.contains(&p.pid) && (found.contains(&p.ppid) || in_session) {
                found.insert(p.pid);
            }
        }
        if found.len() == before {
            break;
        }
    }
    Ok(mine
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
        let mut stopped: Vec<Proc> = Vec::new();
        let mut failed = None;
        loop {
            let found = match channel_processes(paths, not_before_us) {
                Ok(found) => found,
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            };
            let new: Vec<Proc> = found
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
    #[cfg(target_os = "linux")]
    paths.check_runtime_dir()?;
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
            not_before_us: earliest_start_us(since.as_micros() as u64),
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
fn signal_same(p: &Proc, sig: i32) -> bool {
    p.pid > 1
        && sample::proc(p.pid).is_some_and(|now| now.start_us == p.start_us && !now.zombie)
        // SAFETY: no preconditions.
        && unsafe { libc::kill(p.pid, sig) } == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn start_bound_includes_the_tick_after_rounding_the_boot_time() {
        assert_eq!(earliest_start_after(2_000_001, 0), 1_000_000);
        assert_eq!(earliest_start_after(3_000_000, 0), 2_000_000);
        assert_eq!(earliest_start_after(1, 0), 0);
    }

    /// A process's start keeps to the boot time pinned before the wall
    /// clock was stepped, which a file it was launched after doesn't.
    #[test]
    fn start_bound_moves_back_with_a_stepped_clock() {
        assert_eq!(earliest_start_after(5_000_000, 2_000_000), 2_000_000);
        assert_eq!(earliest_start_after(2_000_000, 2_000_000), 0);
    }

    #[test]
    fn descendants_refuse_launchd_and_non_processes() {
        for root in [1, 0, -1, i32::MIN] {
            let err = descendants(root).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{root}");
        }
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

    fn gone(p: &Proc) -> bool {
        (0..100).any(|_| {
            let there =
                sample::proc(p.pid).is_some_and(|now| now.start_us == p.start_us && !now.zombie);
            if there {
                std::thread::sleep(Duration::from_millis(20));
            }
            !there
        })
    }

    fn with_child(pid: i32) -> (Proc, Proc) {
        for _ in 0..100 {
            if let Some(kid) = descendants(pid).unwrap().first() {
                return (sample::proc(pid).unwrap(), kid.clone());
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
        let spared = |p: &Proc| p.pid == root.pid;
        let (found, _) = stop_trees(&[stop(root.start_us)], spared, STOP_GRACE).unwrap();
        assert!(found.is_empty(), "spared");
        assert!(
            sample::proc(root.pid).is_some_and(|p| !p.zombie),
            "left alone"
        );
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
        let spared = |p: &Proc| p.pid == kid.pid;
        let (found, _) = stop_trees(&[stop], spared, STOP_GRACE).unwrap();
        assert_eq!(found, [root.pid]);
        assert!(gone(&root));
        let kept = sample::proc(kid.pid).is_some_and(|p| p.start_us == kid.start_us && !p.zombie);
        // SAFETY: the sleep this test started, checked by start time above.
        unsafe { libc::kill(kid.pid, libc::SIGKILL) };
        assert!(kept, "the spared child runs on");
    }

    /// A run recorded without a token still has the processes left in its
    /// session, which are no longer its child's descendants.
    #[test]
    fn run_members_without_a_token_include_the_session() {
        use std::os::unix::process::CommandExt;
        // The subshell exits, so its sleep is handed to launchd but stays
        // in the child's session.
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "(sleep 30 >/dev/null 2>&1 &); echo; exec sleep 30"])
            .stdout(std::process::Stdio::piped());
        // SAFETY: setsid is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        /// Kills the child's session, however the test ends.
        struct Session(std::process::Child);
        impl Drop for Session {
            fn drop(&mut self) {
                // SAFETY: processes this test started, in their own session.
                unsafe { libc::kill(-(self.0.id() as i32), libc::SIGKILL) };
                let _ = self.0.wait();
            }
        }
        let mut child = Session(cmd.spawn().unwrap());
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.0.stdout.take().unwrap()),
            &mut line,
        )
        .unwrap();
        // The subshell has exited once the line is out: its sleep is
        // outside the child's tree, in its session.
        let pid = child.0.id() as i32;
        let start_us = sample::proc(pid).unwrap().start_us;
        let orphan = (sample::processes().unwrap().into_iter())
            .find(|p| {
                // SAFETY: no preconditions.
                p.pid != pid && p.ppid != pid && unsafe { libc::getsid(p.pid) } == pid
            })
            .expect("the backgrounded sleep")
            .pid;
        let info = crate::session_dir::ChildInfo {
            pid,
            pgid: pid,
            boot_uuid: boot_session_uuid().unwrap(),
            start_us,
            run_id: String::new(),
            run_token: String::new(),
            coalition: None,
        };
        let members = run_members(&info).unwrap();
        drop(child);
        assert!(members.contains(&pid), "{members:?}");
        assert!(members.contains(&orphan), "{orphan} in {members:?}");
    }

    /// `pid` as a run's token carrier in `coalition`.
    fn carrier(pid: i32, coalition: Option<u64>, app: bool) -> Carrier {
        let mut proc = sample::proc(std::process::id() as i32).unwrap();
        proc.pid = pid;
        Carrier {
            proc,
            coalition,
            app,
        }
    }

    #[test]
    fn only_what_is_outside_the_run_s_coalition_or_in_an_app_s_is_spared() {
        let left = |run| -> Vec<i32> {
            let carriers = vec![
                carrier(10, Some(1), false),
                carrier(20, Some(2), true),
                carrier(21, Some(2), false),
                // A helper whose app is gone.
                carrier(31, Some(3), false),
                carrier(40, None, true),
                carrier(50, None, false),
            ];
            without_opened(carriers, run)
                .iter()
                .map(|p| p.pid)
                .collect()
        };
        assert_eq!(left(Some(1)), [10, 50]);
        assert_eq!(left(None), [10, 31, 50]);
    }

    /// Set to a directory, makes [`opened_app_program`] a process of
    /// [`apps_macos_opens_outlive_the_run_that_opened_them`].
    #[cfg(target_os = "macos")]
    const PROGRAM_DIR: &str = "CHASM_TEST_OPENED_APP_DIR";
    /// What that process is: an app, which starts a `helper` and a
    /// `daemon`, or one that starts nothing.
    #[cfg(target_os = "macos")]
    const PROGRAM_ROLE: &str = "CHASM_TEST_OPENED_APP_ROLE";

    /// Not a test unless [`PROGRAM_DIR`] is set: the program of the app the
    /// test below opens, which is a copy of this test binary.
    #[cfg(target_os = "macos")]
    #[test]
    fn opened_app_program() {
        let Some(dir) = std::env::var_os(PROGRAM_DIR).map(std::path::PathBuf::from) else {
            return;
        };
        let role = std::env::var(PROGRAM_ROLE).unwrap_or_else(|_| "app".to_owned());
        let me = std::process::id();
        let mut started = Vec::new();
        if role == "app" {
            for (role, daemon) in [("helper", false), ("daemon", true)] {
                let mut cmd = program(&std::env::current_exe().unwrap(), &dir, role);
                if daemon {
                    daemonize(&mut cmd);
                }
                started.push(cmd.spawn().unwrap());
            }
        }
        let file = dir.join(format!("{role}.{me}"));
        std::fs::write(file, "").unwrap();
        // Ends by itself if the test can't end it.
        std::thread::sleep(Duration::from_secs(60));
        for mut child in started {
            let _ = child.wait();
        }
        std::process::exit(0);
    }

    /// The test binary at `exe` as [`opened_app_program`] in `role`.
    #[cfg(target_os = "macos")]
    fn program(exe: &std::path::Path, dir: &std::path::Path, role: &str) -> std::process::Command {
        let mut cmd = std::process::Command::new(exe);
        cmd.args(["--exact", "procs::tests::opened_app_program"])
            .env(PROGRAM_DIR, dir)
            .env(PROGRAM_ROLE, role)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        cmd
    }

    /// Has `cmd` run in a session of its own, below launchd.
    #[cfg(target_os = "macos")]
    fn daemonize(cmd: &mut std::process::Command) {
        use std::os::unix::process::CommandExt;
        // SAFETY: fork, setsid and _exit are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                if libc::fork() > 0 {
                    libc::_exit(0);
                }
                Ok(())
            });
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn apps_macos_opens_outlive_the_run_that_opened_them() {
        use std::os::unix::process::CommandExt;

        /// Kills the processes that noted themselves in it, when dropped.
        struct Noted(tempfile::TempDir);
        impl Noted {
            fn of(&self, role: &str) -> Vec<Proc> {
                std::fs::read_dir(self.0.path())
                    .unwrap()
                    .flatten()
                    .filter_map(|e| {
                        let name = e.file_name().into_string().ok()?;
                        let pid = name.strip_prefix(role)?.strip_prefix('.')?;
                        sample::proc(pid.parse().ok()?).filter(|p| !p.zombie)
                    })
                    .collect()
            }

            fn wait(&self, role: &str, count: usize) -> Vec<Proc> {
                let deadline = Instant::now() + Duration::from_secs(30);
                loop {
                    let found = self.of(role);
                    if found.len() == count {
                        return found;
                    }
                    assert!(Instant::now() < deadline, "{role}: {found:?}");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        impl Drop for Noted {
            fn drop(&mut self) {
                for role in ["app", "helper", "daemon", "direct", "nohup", "detached"] {
                    for p in self.of(role) {
                        signal_same(&p, libc::SIGKILL);
                    }
                }
            }
        }

        let bundle = tempfile::tempdir().unwrap();
        let contents = bundle.path().join("ChasmOpened.app/Contents");
        let exe = contents.join("MacOS/ChasmOpened");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>test.chasm.opened</string>
<key>CFBundleExecutable</key><string>ChasmOpened</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSBackgroundOnly</key><true/>
</dict></plist>"#,
        )
        .unwrap();

        let noted = Noted(tempfile::tempdir().unwrap());
        let dir = noted.0.path();
        let me = sample::proc(std::process::id() as i32).unwrap();
        let token = format!("test-opened-{}-{}", me.pid, me.start_us);
        let token_env = crate::session_dir::RUN_TOKEN_ENV;
        for _ in 0..2 {
            let status = std::process::Command::new("/usr/bin/open")
                .args(["-g", "-n"])
                .arg(bundle.path().join("ChasmOpened.app"))
                .args(["--args", "--exact", "procs::tests::opened_app_program"])
                .env(token_env, &token)
                .env(PROGRAM_DIR, dir)
                .env_remove(PROGRAM_ROLE)
                .status()
                .unwrap();
            assert!(status.success());
        }
        // Started by the run itself, from inside the bundle.
        let mut direct = program(&exe, dir, "direct");
        direct.env(token_env, &token);
        let mut direct = direct.spawn().unwrap();
        let _direct = Killed(&mut direct);
        let mut nohup = program(&exe, dir, "nohup");
        nohup.env(token_env, &token).process_group(0);
        // SAFETY: signal is async-signal-safe.
        unsafe {
            nohup.pre_exec(|| {
                libc::signal(libc::SIGHUP, libc::SIG_IGN);
                Ok(())
            });
        }
        let mut nohup = nohup.spawn().unwrap();
        let _nohup = Killed(&mut nohup);
        let mut detached = program(&exe, dir, "detached");
        daemonize(detached.env(token_env, &token));
        detached.spawn().unwrap().wait().unwrap();

        let pids = |mut procs: Vec<Proc>| -> Vec<i32> {
            procs.sort_by_key(|p| p.pid);
            procs.iter().map(|p| p.pid).collect()
        };
        let opened: Vec<Proc> = ["app", "helper", "daemon"]
            .into_iter()
            .flat_map(|role| noted.wait(role, 2))
            .collect();
        let run = pids(
            ["direct", "nohup", "detached"]
                .into_iter()
                .flat_map(|role| noted.wait(role, 1))
                .collect(),
        );
        let boot = boot_session_uuid().unwrap();
        let coalition = sample::coalition(me.pid);
        assert!(coalition.is_some());
        let left = |coalition, sig| {
            let mut pids =
                signal_leftovers(&token, None, coalition, me.start_us, &boot, sig).unwrap();
            pids.sort_unstable();
            pids
        };
        assert_eq!(left(coalition, 0), run);
        assert_eq!(left(None, 0), run, "without the run's coalition");
        let info = crate::session_dir::ChildInfo {
            // No process: the run's child is gone.
            pid: i32::MAX,
            pgid: i32::MAX,
            boot_uuid: boot.clone(),
            start_us: me.start_us,
            run_id: String::new(),
            run_token: token.clone(),
            coalition,
        };
        assert_eq!(run_members(&info).unwrap(), run);

        assert_eq!(left(coalition, libc::SIGKILL), run);
        let still = |p: &Proc| signal_same(p, 0);
        assert!(opened.iter().all(still), "an opened app was ended");
        // What an app leaves is still not the run's.
        for app in noted.of("app") {
            signal_same(&app, libc::SIGKILL);
            assert!(gone(&app));
        }
        assert_eq!(left(coalition, 0), [0; 0]);
        assert_eq!(noted.of("helper").len(), 2);
    }

    #[test]
    fn reads_own_process() {
        let info = sample::proc(std::process::id() as i32).unwrap();
        assert!(!info.zombie && info.start_us > 0);
        // SAFETY: no preconditions.
        assert_eq!(info.uid, unsafe { libc::geteuid() });
        let uuid = boot_session_uuid().unwrap();
        assert_eq!(uuid.len(), 36, "{uuid}");
        assert!(os::all_pids().unwrap().contains(&info.pid));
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
        while sample::proc(child).is_some_and(|p| !p.zombie) {
            assert!(Instant::now() < deadline, "the child outlived the guard");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!paths.runtime_dir.exists());
        assert!(channel_processes(&paths, 0).unwrap().is_empty());
        assert!(
            signal_same(&sample::proc(other_pid as i32).unwrap(), 0),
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
