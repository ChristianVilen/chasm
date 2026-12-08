//! The jobs thread: samples what the processes of chasm's agents and
//! terminals, and those working in its worktrees, use, and serves it as
//! the `Jobs` topic.
//!
//! Every [`FULL`] it reads the process table, groups it into jobs
//! ([`classify`]) and reads each job's processes' CPU time and footprint
//! ([`usage`]); strays are looked for only then, by every other process's
//! working directory. While a connection watches worktrees
//! ([`ClientMsg::WatchJobs`](chasm_protocol::ClientMsg::WatchJobs)), every
//! [`FAST`] it samples theirs again, and the others keep their numbers.
//! Each sample goes out to every subscriber as a whole snapshot.
//!
//! Nothing is sampled until recovery has finished. Who owns a run, and
//! where sessions and worktrees are, comes from the global actor's
//! published state, never the database.
//!
//! What a running turn started is spared from the runaway flag (a build
//! or test the agent runs because it was asked), as is a shell's
//! foreground job for its first [`FOREGROUND_GRACE`] and the shell itself.
//! A job the user dismissed is spared until its process ends; chasmd
//! forgets dismissals when it exits.

mod classify;
mod usage;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use chasm_model::{RunSeq, SessionId, TerminalId};
use chasm_protocol::{
    Host, Job, JobOwner, JobProc, JobRole, JobsSnapshot, MemoryPressure, SubId, TopicSnapshot,
    WorktreeRef,
};
use chasm_run::sample::{self, ArgsReader, Pressure, Proc};
use chasm_shim_protocol::ShimKind;

use self::classify::{Grouped, Root, Table};
use self::usage::{Counters, Now, Reading, Thresholds, Track};
use crate::Shared;
use crate::ctl::RunState;
use crate::publish::global::GlobalMsg;
use crate::publish::out::{Conn, ConnId};

/// How often every job is sampled.
pub const FULL: Duration = Duration::from_secs(15);
/// How often a watched worktree's jobs are.
pub const FAST: Duration = Duration::from_secs(2);
/// How long a shell's foreground job isn't flagged.
const FOREGROUND_GRACE_MS: i64 = 15 * 60_000;
/// How long before a turn started a command may have started and still be
/// the turn's: the turn's start is when its evidence was seen.
const TURN_SLACK_MS: i64 = 2_000;
/// How soon to try again while recovery blocks sampling.
const BLOCKED_RETRY: Duration = Duration::from_millis(250);
/// How long a sample waits for the global actor.
const OWNERS_WAIT: Duration = Duration::from_secs(2);

/// What the jobs thread is told.
pub enum JobsMsg {
    Subscribe {
        conn: Arc<Conn>,
        sub: SubId,
    },
    Unsubscribe {
        conn: ConnId,
        sub: SubId,
    },
    Closed(ConnId),
    /// A connection's watched worktrees, replacing its earlier ones.
    Watch {
        conn: ConnId,
        worktrees: Vec<WorktreeRef>,
        all: bool,
    },
    /// Stop flagging the job the process `pid` started at `start_us`
    /// names, and tell subscribers.
    Dismiss {
        pid: i32,
        start_us: u64,
    },
    /// The latest snapshot, after sampling every job first if `fresh`;
    /// `None` before the first sample.
    Latest {
        fresh: bool,
        reply: Sender<Option<JobsSnapshot>>,
    },
}

/// Who owns which process, as the global actor publishes it.
#[derive(Clone, Debug, Default)]
pub struct Owners {
    /// Each session's directory, symlinks resolved, and when its running
    /// turn started.
    pub sessions: Vec<(SessionId, PathBuf, Option<i64>)>,
    pub terminals: Vec<(TerminalId, WorktreeRef)>,
    pub worktrees: Vec<WorktreeRef>,
}

impl Owners {
    /// The worktree holding `dir`: the deepest one, as worktrees nest.
    fn worktree_of(&self, dir: &Path) -> Option<usize> {
        self.worktrees
            .iter()
            .enumerate()
            .filter(|(_, w)| dir.starts_with(&w.path))
            .max_by_key(|(_, w)| w.path.len())
            .map(|(i, _)| i)
    }
}

/// Starts the jobs thread.
pub fn spawn(shared: Weak<Shared>, global: Sender<GlobalMsg>) -> Sender<JobsMsg> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("chasmd-jobs".into())
        .spawn(move || Worker::new(shared, global).run(&rx));
    tx
}

/// A job's identity across samples: its naming process's pid and start,
/// whatever role it has.
type JobKey = (i32, u64);

struct Worker {
    shared: Weak<Shared>,
    global: Sender<GlobalMsg>,
    subs: Vec<(Arc<Conn>, SubId)>,
    watches: HashMap<ConnId, (Vec<WorktreeRef>, bool)>,
    dismissed: HashSet<(i32, u64)>,
    counters: Counters,
    tracks: HashMap<JobKey, Track>,
    /// Commands by process and the name it had when read: an exec reads
    /// again.
    commands: HashMap<(i32, u64), (String, String)>,
    args: Option<ArgsReader>,
    /// The strays the last full sample found: pid, start, worktree.
    strays: Vec<(i32, u64, WorktreeRef)>,
    owners: Owners,
    /// Each agent's attached run, as the last sample read them.
    runs: HashMap<SessionId, RunSeq>,
    latest: Option<JobsSnapshot>,
    cpus: u32,
    memory: u64,
    limits: Thresholds,
    next_full: Instant,
    next_fast: Instant,
}

impl Worker {
    fn new(shared: Weak<Shared>, global: Sender<GlobalMsg>) -> Self {
        let cpus = sample::logical_cpus().unwrap_or(0);
        let memory = sample::memory_size().unwrap_or(0);
        let now = Instant::now();
        Self {
            shared,
            global,
            subs: Vec::new(),
            watches: HashMap::new(),
            dismissed: HashSet::new(),
            counters: Counters::default(),
            tracks: HashMap::new(),
            commands: HashMap::new(),
            args: ArgsReader::new().ok(),
            strays: Vec::new(),
            owners: Owners::default(),
            runs: HashMap::new(),
            latest: None,
            cpus,
            memory,
            limits: Thresholds::for_host(cpus, memory),
            next_full: now,
            next_fast: now + FAST,
        }
    }

    fn run(mut self, rx: &Receiver<JobsMsg>) {
        loop {
            let wake = if self.watching() {
                self.next_full.min(self.next_fast)
            } else {
                self.next_full
            };
            match rx.recv_timeout(wake.saturating_duration_since(Instant::now())) {
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = Instant::now();
            if now >= self.next_full {
                self.tick(true);
            } else if self.watching() && now >= self.next_fast {
                self.tick(false);
            }
        }
    }

    fn watching(&self) -> bool {
        self.watches.values().any(|(w, all)| *all || !w.is_empty())
    }

    fn handle(&mut self, msg: JobsMsg) {
        match msg {
            JobsMsg::Subscribe { conn, sub } => {
                let snapshot = match &self.latest {
                    Some(latest) => TopicSnapshot::Jobs {
                        snapshot: Box::new(latest.clone()),
                    },
                    None => TopicSnapshot::Building { done: 0, total: 0 },
                };
                if conn.subscribe(sub, snapshot) {
                    self.subs.push((conn, sub));
                }
            }
            JobsMsg::Unsubscribe { conn, sub } => {
                if let Some(at) = self
                    .subs
                    .iter()
                    .position(|(c, s)| c.id == conn && *s == sub)
                {
                    let (conn, sub) = self.subs.remove(at);
                    conn.unsubscribe(sub);
                }
            }
            JobsMsg::Closed(conn) => {
                self.subs.retain(|(c, _)| c.id != conn);
                self.watches.remove(&conn);
            }
            JobsMsg::Watch {
                conn,
                worktrees,
                all,
            } => {
                let covered = |w: &WorktreeRef| {
                    self.watches
                        .values()
                        .any(|(ws, all)| *all || ws.contains(w))
                };
                let all_before = self.watches.values().any(|(_, all)| *all);
                let new = (all && !all_before) || worktrees.iter().any(|w| !covered(w));
                self.watches.insert(conn, (worktrees, all));
                if new {
                    // What a watcher just asked for shows fresh at once.
                    self.next_fast = Instant::now();
                }
            }
            JobsMsg::Dismiss { pid, start_us } => {
                self.dismissed.insert((pid, start_us));
                if let Some(latest) = &mut self.latest {
                    for job in &mut latest.jobs {
                        if job.pid == pid && job.start_us == start_us {
                            job.runaway = None;
                            job.dismissed = true;
                        }
                    }
                    self.publish();
                }
            }
            JobsMsg::Latest { fresh, reply } => {
                if fresh {
                    self.tick(true);
                }
                let _ = reply.send(self.latest.clone());
            }
        }
    }

    /// Samples every job if `full`, else the watched worktrees' jobs.
    fn tick(&mut self, full: bool) {
        let started = Instant::now();
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        if !shared.state().global_blockers().is_empty() {
            // Watched or not, nothing is sampled before then.
            self.next_full = started + BLOCKED_RETRY;
            self.next_fast = self.next_full;
            return;
        }
        // Everything, until there is a first snapshot to keep numbers of.
        let full = full || self.latest.is_none();
        self.next_fast = started + FAST;
        if full {
            self.next_full = started + FULL;
        }
        let roots = self.roots(&shared);
        drop(shared);
        // Before the table: a process missing from it started after.
        let now = Now {
            steady_ms: sample::monotonic_ms(),
            wall_ms: crate::now_ms(),
        };
        let table = match sample::processes() {
            Ok(procs) => {
                // SAFETY: no preconditions.
                let uid = unsafe { libc::geteuid() };
                Table::new(procs.into_iter().filter(|p| p.uid == uid).collect())
            }
            Err(e) => {
                eprintln!("chasmd: cannot list processes: {e}");
                return;
            }
        };
        let (mut grouped, claimed) = classify::group(&table, &roots, sample::sid);
        if full {
            self.find_strays(&table, &claimed);
        }
        let (seeds, stray_worktrees) = classify::stray_seeds(&self.strays, &table);
        grouped.extend(classify::strays(&table, &claimed, &seeds, &stray_worktrees));

        let alive = |pid: i32, start: u64| table.get(pid).is_some_and(|p| p.start_us == start);
        self.counters.prune(&alive);
        self.dismissed.retain(|&(pid, start)| alive(pid, start));
        if full {
            self.commands.retain(|&(pid, start), _| alive(pid, start));
        }

        let all = full || self.watches.values().any(|(_, all)| *all);
        let watched: HashSet<WorktreeRef> = self
            .watches
            .values()
            .flat_map(|(w, _)| w.iter().cloned())
            .collect();
        let in_sample =
            |w: &Option<WorktreeRef>| all || w.as_ref().is_some_and(|w| watched.contains(w));
        let sampled: Vec<Grouped> = grouped
            .into_iter()
            .filter(|g| in_sample(&g.worktree))
            .collect();
        let mut jobs: Vec<Job> = sampled
            .iter()
            .filter_map(|g| self.measure(&table, g, now))
            .collect();
        let keys: HashSet<JobKey> = jobs.iter().map(|j| (j.pid, j.start_us)).collect();
        if full {
            self.tracks.retain(|k, _| keys.contains(k));
        } else if let Some(latest) = &self.latest {
            // The rest keep the numbers of their last sample.
            jobs.extend(
                latest
                    .jobs
                    .iter()
                    .filter(|j| !in_sample(&j.worktree) && !keys.contains(&(j.pid, j.start_us)))
                    .cloned(),
            );
        }
        jobs.sort_by_key(|j| matches!(j.role, JobRole::Stray {}));
        self.latest = Some(JobsSnapshot {
            sampled_at_ms: now.wall_ms,
            host: Host {
                cpus: self.cpus,
                memory: self.memory,
                used: sample::memory_used(),
                pressure: sample::memory_pressure().map(|p| match p {
                    Pressure::Normal => MemoryPressure::Normal {},
                    Pressure::Warning => MemoryPressure::Elevated {},
                    Pressure::Critical => MemoryPressure::Critical {},
                }),
            },
            jobs,
        });
        self.publish();
        let took = started.elapsed();
        if took > Duration::from_millis(250) {
            eprintln!(
                "chasmd: sampling {} jobs took {} ms",
                self.latest.as_ref().map_or(0, |l| l.jobs.len()),
                took.as_millis()
            );
        }
    }

    /// The agents' and terminals' processes chasm started, owned as the
    /// global actor last said; its last answer stands if it doesn't
    /// answer in time.
    fn roots(&mut self, shared: &Shared) -> Vec<Root> {
        let (tx, rx) = mpsc::channel();
        if self.global.send(GlobalMsg::JobOwners(tx)).is_ok()
            && let Ok(owners) = rx.recv_timeout(OWNERS_WAIT)
        {
            self.owners = owners;
        }
        let runs: Vec<(String, String, ShimKind, i32, Option<u64>)> = shared
            .state()
            .runs
            .values()
            .filter_map(|r| match (r.kind, &r.state) {
                (Some(kind), RunState::Attached { child_pid }) => Some((
                    r.session_id.clone(),
                    r.run_id.clone(),
                    kind,
                    *child_pid,
                    r.child_start_us,
                )),
                _ => None,
            })
            .collect();
        let mut roots = Vec::new();
        self.runs.clear();
        for (owner, run, kind, child, start_us) in runs {
            let root = match kind {
                ShimKind::Agent => {
                    let Some((session, cwd, _)) = self
                        .owners
                        .sessions
                        .iter()
                        .find(|(s, _, _)| s.to_string() == owner)
                    else {
                        continue;
                    };
                    if let Some(run) = crate::source::parse_run(&run) {
                        self.runs.insert(*session, run);
                    }
                    Root {
                        owner: JobOwner::Agent { session: *session },
                        shell: false,
                        child,
                        start_us,
                        worktree: self
                            .owners
                            .worktree_of(cwd)
                            .map(|i| self.owners.worktrees[i].clone()),
                    }
                }
                ShimKind::Pty => {
                    let Some((terminal, worktree)) = self
                        .owners
                        .terminals
                        .iter()
                        .find(|(t, _)| t.to_string() == owner)
                    else {
                        continue;
                    };
                    Root {
                        owner: JobOwner::Terminal {
                            terminal: *terminal,
                        },
                        shell: true,
                        child,
                        start_us,
                        worktree: Some(worktree.clone()),
                    }
                }
            };
            roots.push(root);
        }
        roots
    }

    /// Looks for processes chasm didn't start working in its worktrees:
    /// this user's, not chasmd's own nor its ancestors'.
    fn find_strays(&mut self, table: &Table, claimed: &HashSet<i32>) {
        self.strays.clear();
        if self.owners.worktrees.is_empty() {
            return;
        }
        let me = std::process::id() as i32;
        let mut spared: HashSet<i32> = table.tree(me).into_iter().collect();
        let mut up = table.get(me).map(|p| p.ppid);
        while let Some(pid) = up.filter(|&p| p > 1 && spared.insert(p)) {
            up = table.get(pid).map(|p| p.ppid);
        }
        for p in &table.procs {
            if p.zombie || claimed.contains(&p.pid) || spared.contains(&p.pid) {
                continue;
            }
            let Some(cwd) = sample::cwd(p.pid) else {
                continue;
            };
            if let Some(i) = self.owners.worktree_of(&cwd) {
                self.strays
                    .push((p.pid, p.start_us, self.owners.worktrees[i].clone()));
            }
        }
    }

    /// Reads a job's processes and adds the sample to its track.
    fn measure(&mut self, table: &Table, g: &Grouped, now: Now) -> Option<Job> {
        let anchor = table.get(g.anchor)?;
        let mut readings = Vec::with_capacity(g.members.len());
        let mut procs = Vec::with_capacity(g.members.len());
        for &pid in &g.members {
            let Some(p) = table.get(pid) else { continue };
            let Some(usage) = sample::usage(pid) else {
                continue;
            };
            readings.push(Reading {
                pid,
                parent: (p.ppid, table.get(p.ppid).map_or(0, |pp| pp.start_us)),
                start_us: p.start_us,
                usage,
            });
            procs.push(JobProc {
                pid,
                name: p.name.clone(),
                footprint: usage.footprint,
            });
        }
        let footprint = procs.iter().map(|p| p.footprint).sum();
        let key = (anchor.pid, anchor.start_us);
        let dismissed = self.dismissed.contains(&(anchor.pid, anchor.start_us));
        let spared = dismissed || self.spared(g, anchor, now);
        let track = self.tracks.entry(key).or_default();
        let ran = self.counters.advance(&readings, track.last_us);
        let figures = track.sample(now, ran, footprint, spared, &self.limits);
        let command = self.command(anchor, g.role);
        let run = match &g.owner {
            JobOwner::Agent { session } => self.runs.get(session).copied(),
            _ => None,
        };
        Some(Job {
            owner: g.owner.clone(),
            worktree: g.worktree.clone(),
            role: g.role,
            run,
            pid: anchor.pid,
            start_us: anchor.start_us,
            pgid: anchor.pgid,
            command,
            procs,
            cpu: figures.cpu,
            cpu5: figures.cpu5,
            footprint,
            growing: figures.growing,
            runaway: figures.runaway,
            dismissed,
        })
    }

    /// Whether a job is not to be flagged, whatever it uses.
    fn spared(&self, g: &Grouped, anchor: &Proc, now: Now) -> bool {
        let started_ms = (anchor.start_us / 1000) as i64;
        match (&g.role, &g.owner) {
            (JobRole::Shell {}, _) => true,
            (JobRole::Foreground {}, _) => now.wall_ms - started_ms < FOREGROUND_GRACE_MS,
            (JobRole::Command {}, JobOwner::Agent { session }) => self
                .owners
                .sessions
                .iter()
                .find(|(s, _, _)| s == session)
                .and_then(|(_, _, turn)| *turn)
                .is_some_and(|turn| started_ms >= turn - TURN_SLACK_MS),
            _ => false,
        }
    }

    /// What a job's naming process runs, as the user would name it.
    fn command(&mut self, anchor: &Proc, role: JobRole) -> String {
        let key = (anchor.pid, anchor.start_us);
        if let Some((name, command)) = self.commands.get(&key)
            && *name == anchor.name
        {
            return command.clone();
        }
        let Some(args) = self.args.as_mut().and_then(|r| r.args(anchor.pid)) else {
            return anchor.name.clone();
        };
        let command = match role {
            JobRole::Runtime {} | JobRole::Shell {} => classify::program(&args),
            _ => classify::command_line(&args),
        };
        let command = if command.is_empty() {
            anchor.name.clone()
        } else {
            command
        };
        self.commands
            .insert(key, (anchor.name.clone(), command.clone()));
        command
    }

    fn publish(&mut self) {
        let Some(latest) = &self.latest else { return };
        self.subs.retain(|(conn, sub)| {
            conn.push_snapshot(
                *sub,
                TopicSnapshot::Jobs {
                    snapshot: Box::new(latest.clone()),
                },
            )
        });
    }
}
