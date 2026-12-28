//! What Chasm's processes use, from chasmd's `Jobs` topic: the formats its
//! numbers show in, what the views ask of a snapshot, and the runaway
//! chips, ports and lines of processes Chasm didn't start the sidebar
//! draws.
//!
//! The sidebar takes only its chips ([`Chips`]), ports ([`Ports`]),
//! strays ([`Strays`]) and the hovered agent's memory, so a sample that
//! changes none of them draws nothing there. The
//! status bar takes its item ([`StatusItem`]); the hover cards and the
//! Processes popover, which show every number, draw from the snapshot.

pub mod view;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use chasm_config::OutsideProcesses;
use chasm_model::{RunSeq, SessionId, TerminalId};
use chasm_protocol::{
    GoneWorktree, Job, JobOwner, JobRole, JobsSnapshot, MemoryPressure, ProjectId, RunawayKind,
    WorktreeRef,
};
use gpui::{App, Global};

use crate::fmt::bytes;
use crate::hosts::HostId;
use crate::sidebar::SidebarModel;
use crate::sidebar::model::AgentRow;

/// CPU as a share of one core, so 400% is four cores: "<1%", "64%".
pub fn cpu(share: f32) -> String {
    if share < 0.5 {
        "<1%".to_owned()
    } else {
        format!("{}%", share.round())
    }
}

/// How long ago `ms` was, as a runaway's tooltip says it: `None` within
/// the minute.
fn for_how_long(ms: i64, now_ms: i64) -> Option<String> {
    let min = ((now_ms - ms) as f64 / 60_000.).round() as i64;
    match min {
        ..1 => None,
        1..60 => Some(format!("{min} min")),
        60..1410 => Some(format!("{} h", (min as f64 / 60.).round())),
        1410..2160 => Some("1 day".to_owned()),
        _ => Some(format!("{} days", (min as f64 / 1440.).round())),
    }
}

/// The latest snapshot, and the index to name what it lists by, for
/// what reads them only when it shows: a tooltip, or a menu.
#[derive(Clone, Default)]
pub struct Latest {
    pub jobs: Option<Rc<JobsSnapshot>>,
    pub memory: Memory,
    pub model: Rc<SidebarModel>,
}

/// Per-host cache of [`Latest`] snapshots so multiple daemons never
/// overwrite each other's jobs or process metadata.
#[derive(Default)]
struct LatestByHost(HashMap<HostId, Latest>);

impl Global for LatestByHost {}

impl Latest {
    /// Stores `latest` for `host`.
    pub fn set_for_host(host: &HostId, latest: Latest, cx: &mut App) {
        if !cx.has_global::<LatestByHost>() {
            cx.set_global(LatestByHost::default());
        }
        cx.global_mut::<LatestByHost>()
            .0
            .insert(host.clone(), latest);
    }

    pub fn remove_host(host: &HostId, cx: &mut App) {
        if cx.has_global::<LatestByHost>() {
            cx.global_mut::<LatestByHost>().0.remove(host);
        }
    }

    pub fn for_host<'a>(host: &HostId, cx: &'a App) -> Option<&'a Latest> {
        cx.try_global::<LatestByHost>()
            .and_then(|map| map.0.get(host))
    }

    pub fn memory_for(host: &HostId, cx: &App) -> Memory {
        Self::for_host(host, cx)
            .map(|l| l.memory)
            .unwrap_or_default()
    }

    pub fn get_for(host: &HostId, cx: &App) -> Option<Rc<JobsSnapshot>> {
        Self::for_host(host, cx).and_then(|l| l.jobs.clone())
    }

    pub fn get(cx: &App) -> Option<Rc<JobsSnapshot>> {
        Self::get_for(&HostId::Local, cx)
    }
}

/// Whether macOS reports memory pressure.
pub fn under_pressure(s: &JobsSnapshot) -> bool {
    matches!(
        s.host.pressure,
        Some(MemoryPressure::Elevated {} | MemoryPressure::Critical {})
    )
}

/// The jobs of `session`'s agent: its runtime and the commands it started.
pub fn of_agent(s: &JobsSnapshot, session: SessionId) -> impl Iterator<Item = &Job> {
    s.jobs
        .iter()
        .filter(move |j| j.owner == JobOwner::Agent { session })
}

/// `session`'s agent's runtime: its CLI and what it keeps.
pub fn runtime(s: &JobsSnapshot, session: SessionId) -> Option<&Job> {
    of_agent(s, session).find(|j| j.role == JobRole::Runtime {})
}

/// The jobs in `worktree`, strays included.
pub fn in_worktree<'a>(
    s: &'a JobsSnapshot,
    worktree: &WorktreeRef,
) -> impl Iterator<Item = &'a Job> + use<'a> {
    let worktree = worktree.clone();
    s.jobs
        .iter()
        .filter(move |j| j.worktree.as_ref() == Some(&worktree))
}

/// Process sums use job footprints. Each job already includes its processes.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Memory {
    /// It is a server's, where no desktop app runs.
    server: bool,
    app: Option<u64>,
    daemon: Option<u64>,
    agents: u64,
    terminals: u64,
}

impl Memory {
    pub fn of(s: &JobsSnapshot, app: Option<u64>) -> Self {
        let mut m = Self {
            app,
            daemon: s.daemon_footprint,
            ..Self::default()
        };
        for j in &s.jobs {
            match j.owner {
                JobOwner::Agent { .. } => m.agents += j.footprint,
                JobOwner::Terminal { .. } => m.terminals += j.footprint,
                JobOwner::Stray {} => {}
            }
        }
        m
    }

    /// What a server's service, agents and terminals use.
    pub fn of_server(s: &JobsSnapshot) -> Self {
        Self {
            server: true,
            ..Self::of(s, None)
        }
    }

    fn work(self) -> u64 {
        self.agents + self.terminals
    }

    fn overhead(self) -> Option<u64> {
        match self.server {
            true => self.daemon,
            false => self.app.zip(self.daemon).map(|(a, d)| a + d),
        }
    }

    fn total(self) -> Option<u64> {
        self.overhead().map(|n| n + self.work())
    }

    pub fn summary(self) -> MemorySummary {
        MemorySummary {
            app: (!self.server).then(|| memory_text(self.app)),
            daemon: memory_text(self.daemon),
            overhead: memory_text(self.overhead()),
            agents: memory_text(Some(self.agents)),
            terminals: memory_text(Some(self.terminals)),
            work: memory_text(Some(self.work())),
            total: memory_text(self.total()),
        }
    }

    pub fn status(self, host: HostId, pressure: Option<MemoryPressure>) -> StatusItem {
        StatusItem {
            host,
            total: self
                .total()
                .map_or_else(|| "—".into(), |n| memory_text(Some(n))),
            pressure,
        }
    }
}

pub fn app_footprint() -> Option<u64> {
    chasm_run::sample::usage(std::process::id() as i32).map(|u| u.footprint)
}

/// What the desktop app's footprint goes to, near enough. The parts add
/// up to `total`: each takes at most what the ones before it left, and
/// `other` is the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppBreakdown {
    pub total: u64,
    /// The buffers its windows draw into, a few frames of each window's
    /// pixels.
    pub windows: u64,
    /// Textures and buffers on the GPU: glyphs, images, icons and effects.
    pub gpu: u64,
    /// Terminal screens and the history fetched to scroll through.
    pub terminals: u64,
    /// Decoded images kept in memory.
    pub images: u64,
    /// The rest of the heap in use: chats, layout, text and caches.
    pub data: u64,
    /// Memory freed but kept by the allocator for reuse, which the system
    /// takes back only when it runs short.
    pub freed: u64,
    /// What none of the parts covers: code, stacks, and what the system
    /// libraries keep of their own.
    pub other: u64,
}

impl AppBreakdown {
    /// The breakdown of `own`, of whose heap `terminals` and `images`
    /// bytes are terminals' and images'.
    pub fn of(own: chasm_run::sample::OwnMemory, terminals: u64, images: u64) -> Self {
        let mut left = own.footprint;
        let mut take = |n: u64| {
            let n = n.min(left);
            left -= n;
            n
        };
        let windows = take(own.surfaces);
        let gpu = take(own.graphics);
        let terminals = terminals.min(own.heap);
        let images = images.min(own.heap - terminals);
        let data = own.heap - terminals - images;
        let (terminals, images, data) = (take(terminals), take(images), take(data));
        let freed = take(own.heap_charged.saturating_sub(own.heap));
        Self {
            total: own.footprint,
            windows,
            gpu,
            terminals,
            images,
            data,
            freed,
            other: left,
        }
    }

    /// What the app holds and uses: all but what it freed.
    pub fn in_use(&self) -> u64 {
        self.total - self.freed
    }

    /// The parts in use as the popover lists them: name, what it holds,
    /// bytes. With `freed` they add up to `total`.
    pub fn parts(&self) -> [(&'static str, &'static str, u64); 6] {
        [
            (
                "Window buffers",
                "frames, larger on larger displays",
                self.windows,
            ),
            ("GPU textures", "glyphs, images, effects", self.gpu),
            (
                "Terminals",
                "screens and fetched scrollback",
                self.terminals,
            ),
            ("Images", "decoded pictures", self.images),
            (
                "Chats & interface",
                "transcripts, layout, caches",
                self.data,
            ),
            ("Other", "code, stacks, system libraries", self.other),
        ]
    }

    /// The sizes shown as text, which changes only when one shown does.
    pub fn summary(&self) -> Vec<String> {
        (self.parts().iter().map(|p| p.2))
            .chain([self.freed, self.in_use()])
            .map(bytes)
            .collect()
    }
}

fn memory_text(footprint: Option<u64>) -> String {
    match footprint {
        None => "Unavailable".to_owned(),
        Some(0) => "0 B".to_owned(),
        Some(n) => bytes(n),
    }
}

#[derive(PartialEq, Eq)]
pub struct MemorySummary {
    /// `None` for a server, where no desktop app runs.
    pub app: Option<String>,
    pub daemon: String,
    pub overhead: String,
    pub agents: String,
    pub terminals: String,
    pub work: String,
    pub total: String,
}

/// The worst runaway among `jobs`: the one furthest over its threshold.
pub fn worst<'a>(jobs: impl IntoIterator<Item = &'a Job>) -> Option<&'a Job> {
    jobs.into_iter()
        .filter(|j| j.runaway.is_some())
        .max_by(|a, b| over(a).total_cmp(&over(b)).then(b.pid.cmp(&a.pid)))
}

fn over(j: &Job) -> f32 {
    j.runaway.as_ref().map_or(0., |r| r.over)
}

/// Whether `job`'s runaway shows red: memory, while macOS is short of it.
pub fn red(s: &JobsSnapshot, job: &Job) -> bool {
    job.runaway
        .as_ref()
        .is_some_and(|r| r.kind == RunawayKind::Memory {} && under_pressure(s))
}

/// A job's processes, as a tooltip names them: its pid, or how many.
pub fn processes(job: &Job) -> String {
    match job.procs.len() {
        0 | 1 => format!("pid {}", job.pid),
        n => format!("{n} processes"),
    }
}

/// Whether the user can stop `job` on its own: anything but an agent's
/// runtime, which its agent's Stop ends, and a shell.
pub fn stoppable(job: &Job) -> bool {
    !matches!(job.role, JobRole::Runtime {} | JobRole::Shell {})
}

/// The jobs the user can stop, as "Stop process…" lists them: those
/// running away first, then by memory.
pub fn to_stop(s: &JobsSnapshot) -> Vec<&Job> {
    let mut jobs: Vec<&Job> = s.jobs.iter().filter(|j| stoppable(j)).collect();
    jobs.sort_by_key(|j| {
        (
            j.runaway.is_none() || j.dismissed,
            std::cmp::Reverse(j.footprint),
        )
    });
    jobs
}

/// What stopping `job` says it stops, and the processes that are: its
/// command and pid, or its command and its children by their group, or
/// for a process outside chasm, a tree of any groups, by their number.
pub fn stop_parts(job: &Job) -> (String, String) {
    match job.procs.len() {
        0 | 1 => (format!("Stop {}", job.command), format!("pid {}", job.pid)),
        _ if job.owner == (JobOwner::Stray {}) => (
            format!("Stop {} and what it started", job.command),
            processes(job),
        ),
        _ => (
            format!("Stop {} and its children", job.command),
            format!("group {}", job.pgid),
        ),
    }
}

/// [`stop_parts`] on one line.
pub fn stop_label(job: &Job) -> String {
    let (what, which) = stop_parts(job);
    format!("{what} · {which}")
}

/// Where a runaway chip's click goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipTarget {
    /// The agent's own runtime: its menu.
    Agent(SessionId),
    /// Any other job: its own menu.
    Job { pid: i32, start_us: u64 },
}

/// A runaway as the sidebar draws it: the number, its color and its
/// tooltip. Two are equal if they draw the same, however far over.
#[derive(Clone, Debug)]
pub struct Chip {
    pub kind: RunawayKind,
    pub red: bool,
    /// The five-minute CPU average, or the memory with "↑" while it grows.
    pub label: String,
    pub tip: String,
    pub target: ChipTarget,
    /// How far over its threshold, to find the worst of several.
    pub over: f32,
}

impl PartialEq for Chip {
    fn eq(&self, other: &Self) -> bool {
        (self.kind, self.red, &self.label, &self.tip, self.target)
            == (
                other.kind,
                other.red,
                &other.label,
                &other.tip,
                other.target,
            )
    }
}

impl Chip {
    /// `job`'s chip, if it runs away.
    pub fn of(s: &JobsSnapshot, job: &Job, now_ms: i64) -> Option<Self> {
        let r = job.runaway.as_ref()?;
        let red = red(s, job);
        let (label, what) = match r.kind {
            RunawayKind::Cpu {} => {
                let avg = cpu(job.cpu5.or(job.cpu).unwrap_or(0.));
                (avg.clone(), format!("{avg} CPU, 5-minute average"))
            }
            RunawayKind::Memory {} => {
                let m = bytes(job.footprint);
                let label = if job.growing {
                    format!("{m}\u{200a}↑")
                } else {
                    m.clone()
                };
                let what = if job.growing {
                    format!("{m}, still growing")
                } else {
                    m
                };
                (label, what)
            }
        };
        let target = match (&job.owner, &job.role) {
            (JobOwner::Agent { session }, JobRole::Runtime {}) => ChipTarget::Agent(*session),
            _ => ChipTarget::Job {
                pid: job.pid,
                start_us: job.start_us,
            },
        };
        let mut tip = format!("{} ({}) · {what}", job.command, processes(job));
        if let Some(d) = for_how_long(r.since_ms, now_ms) {
            tip.push_str(&format!(" for {d}"));
        }
        if red {
            tip.push_str(" · the Mac is short of memory");
        }
        tip.push_str(match target {
            ChipTarget::Agent(_) => " · click for the agent's menu",
            ChipTarget::Job { .. } => " · click for its menu",
        });
        Some(Self {
            kind: r.kind,
            red,
            label,
            tip,
            target,
            over: r.over,
        })
    }
}

/// The runaways the sidebar shows: by agent, by terminal and, for a
/// folded project, its worst.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chips {
    agents: Vec<(SessionId, Chip)>,
    terminals: Vec<(TerminalId, Chip)>,
    projects: Vec<(ProjectId, Chip)>,
}

impl Chips {
    pub fn of(s: &JobsSnapshot, now_ms: i64) -> Self {
        let mut chips = Self::default();
        let flagged = || s.jobs.iter().filter(|j| j.runaway.is_some());
        fn keep<K: PartialEq>(list: &mut Vec<(K, Chip)>, key: K, chip: Chip) {
            match list.iter_mut().find(|(k, _)| *k == key) {
                Some((_, c)) if c.over >= chip.over => {}
                Some((_, c)) => *c = chip,
                None => list.push((key, chip)),
            }
        }
        for job in flagged() {
            let Some(chip) = Chip::of(s, job, now_ms) else {
                continue;
            };
            if let Some(w) = &job.worktree {
                keep(&mut chips.projects, w.project.clone(), chip.clone());
            }
            match &job.owner {
                JobOwner::Agent { session } => keep(&mut chips.agents, *session, chip),
                JobOwner::Terminal { terminal } => keep(&mut chips.terminals, *terminal, chip),
                JobOwner::Stray {} => {}
            }
        }
        chips.agents.sort_by_key(|(k, _)| *k);
        chips.terminals.sort_by_key(|(k, _)| *k);
        chips.projects.sort_by(|a, b| a.0.cmp(&b.0));
        chips
    }

    fn worst<'a>(chips: impl Iterator<Item = &'a Chip>) -> Option<&'a Chip> {
        chips.max_by(|a, b| a.over.total_cmp(&b.over))
    }

    /// An agent's line: its own runaways and its tab's terminals'.
    pub fn agent(&self, session: SessionId, beside: &[TerminalId]) -> Option<&Chip> {
        let own = (self.agents.iter())
            .filter(|(k, _)| *k == session)
            .map(|(_, c)| c);
        let near = (self.terminals.iter())
            .filter(|(k, _)| beside.contains(k))
            .map(|(_, c)| c);
        Self::worst(own.chain(near))
    }

    /// A line of terminals.
    pub fn window(&self, terminals: &[TerminalId]) -> Option<&Chip> {
        Self::worst(
            (self.terminals.iter())
                .filter(|(k, _)| terminals.contains(k))
                .map(|(_, c)| c),
        )
    }

    /// A project's worst, for its folded heading.
    pub fn project(&self, id: &ProjectId) -> Option<&Chip> {
        self.projects.iter().find(|(k, _)| k == id).map(|(_, c)| c)
    }
}

/// A port as a line shows it, with the job listening on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinePort {
    pub listener: chasm_protocol::Port,
    pub raw_available: bool,
    pub worktree: Option<WorktreeRef>,
    /// The job's naming process: its pid and start.
    pub job: (i32, u64),
}

impl LinePort {
    pub fn is_current(&self, snapshot: &JobsSnapshot) -> bool {
        snapshot.jobs.iter().any(|job| {
            (job.pid, job.start_us) == self.job
                && line_ports(job, &shared_ports(&snapshot.jobs)).any(|p| p == *self)
        })
    }

    pub fn raw_host(&self) -> String {
        format!("localhost:{}", self.listener.port)
    }

    pub fn raw_url(&self) -> String {
        format!("http://{}", self.raw_host())
    }

    pub fn named_address(&self) -> Option<&str> {
        self.listener.named_origin()?.strip_prefix("http://")
    }

    pub fn external_url(&self) -> String {
        self.listener
            .named_origin()
            .map_or_else(|| self.raw_url(), str::to_owned)
    }

    /// Neither WebKit host pins named domains to loopback through redirects.
    pub fn preview_url(&self) -> Option<String> {
        (self.is_web() && self.raw_available).then(|| self.raw_url())
    }

    pub fn is_web(&self) -> bool {
        self.listener.web == Some(true)
    }

    /// An explicit choice can also open a port whose probe hasn't answered.
    pub fn can_open(&self) -> bool {
        self.listener.web != Some(false)
    }

    pub fn scope_key(&self) -> (Option<WorktreeRef>, u16) {
        (self.worktree.clone(), self.listener.port)
    }

    fn rank(&self) -> (bool, u16, bool, (i32, u64)) {
        (
            !self.is_web(),
            self.listener.port,
            self.listener.named_origin().is_none(),
            self.job,
        )
    }
}

/// localhost can select either address family, even when only one job is shown.
pub fn shared_ports(jobs: &[Job]) -> HashSet<u16> {
    let mut scopes = std::collections::HashMap::new();
    let mut shared = HashSet::new();
    for job in jobs {
        for p in &job.ports {
            if scopes
                .insert(p.port, &job.worktree)
                .is_some_and(|scope| scope != &job.worktree)
            {
                shared.insert(p.port);
            }
        }
    }
    shared
}

pub fn line_ports<'a>(
    job: &'a Job,
    shared: &'a HashSet<u16>,
) -> impl Iterator<Item = LinePort> + 'a {
    displayed_ports(job, shared).filter(LinePort::actionable)
}

impl LinePort {
    fn actionable(&self) -> bool {
        self.raw_available || self.listener.named_origin().is_some()
    }
}

fn displayed_ports<'a>(
    job: &'a Job,
    shared: &'a HashSet<u16>,
) -> impl Iterator<Item = LinePort> + 'a {
    job.ports.iter().map(move |p| LinePort {
        raw_available: !shared.contains(&p.port),
        listener: p.clone(),
        worktree: job.worktree.clone(),
        job: (job.pid, job.start_us),
    })
}

/// Keep the best address and its job together, once per worktree and port.
pub fn ordered(mut ports: Vec<LinePort>) -> Vec<LinePort> {
    ports.sort_by_key(LinePort::rank);
    let mut seen = HashSet::new();
    ports.retain(|p| seen.insert(p.scope_key()));
    ports
}

/// The ports the sidebar's lines show: those of agents' commands, on the
/// agent's line, and of terminals' jobs, on the terminal's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ports {
    agents: Vec<(SessionId, Vec<LinePort>)>,
    terminals: Vec<(TerminalId, Vec<LinePort>)>,
}

impl Ports {
    pub fn of(s: &JobsSnapshot) -> Self {
        let shared = shared_ports(&s.jobs);
        let mut ports = Self::default();
        fn add<K: PartialEq>(
            list: &mut Vec<(K, Vec<LinePort>)>,
            key: K,
            job: &Job,
            all: &HashSet<u16>,
        ) {
            match list.iter_mut().find(|(k, _)| *k == key) {
                Some((_, p)) => p.extend(line_ports(job, all)),
                None => list.push((key, line_ports(job, all).collect())),
            }
        }
        for job in s.jobs.iter().filter(|j| !j.ports.is_empty()) {
            match &job.owner {
                JobOwner::Agent { session } => add(&mut ports.agents, *session, job, &shared),
                JobOwner::Terminal { terminal } => {
                    add(&mut ports.terminals, *terminal, job, &shared)
                }
                JobOwner::Stray {} => {}
            }
        }
        let agents = ports.agents.iter_mut().map(|(_, p)| p);
        for p in agents.chain(ports.terminals.iter_mut().map(|(_, p)| p)) {
            *p = ordered(std::mem::take(p));
        }
        ports.agents.sort_by_key(|(k, _)| *k);
        ports.terminals.sort_by_key(|(k, _)| *k);
        ports
    }

    /// An agent's line: its commands' ports and its tab's terminals'.
    pub fn agent(&self, session: SessionId, beside: &[TerminalId]) -> Vec<LinePort> {
        let own = (self.agents.iter())
            .filter(|(k, _)| *k == session)
            .flat_map(|(_, p)| p);
        ordered(own.chain(self.near(beside)).cloned().collect())
    }

    /// A line of terminals.
    pub fn window(&self, terminals: &[TerminalId]) -> Vec<LinePort> {
        ordered(self.near(terminals).cloned().collect())
    }

    fn near<'a>(&'a self, terminals: &'a [TerminalId]) -> impl Iterator<Item = &'a LinePort> {
        (self.terminals.iter())
            .filter(|(k, _)| terminals.contains(k))
            .flat_map(|(_, p)| p)
    }

    /// Every port listed, with the job listening on it, for the palette.
    pub fn every(s: &JobsSnapshot) -> Vec<(LinePort, &Job)> {
        let shared = shared_ports(&s.jobs);
        let mut out: Vec<(LinePort, &Job)> = (s.jobs.iter())
            .flat_map(|j| line_ports(j, &shared).map(move |p| (p, j)))
            .collect();
        out.sort_by_key(|(p, _)| p.rank());
        let mut seen = HashSet::new();
        out.retain(|(p, _)| seen.insert((p.scope_key(), p.job)));
        out
    }
}

/// The live worktrees processes Chasm didn't start run in, and the removed
/// ones: what of them decides which cards the sidebar lists.
pub type StrayShape = (Vec<WorktreeRef>, Vec<GoneWorktree>);

/// A process Chasm didn't start, as its line in a card shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct StrayLine {
    pub pid: i32,
    pub start_us: u64,
    pub command: String,
    /// The processes it started, which count with it.
    pub more: usize,
    pub ports: Vec<LinePort>,
    /// Its runaway, which takes its ports' place.
    pub chip: Option<Chip>,
}

/// The lines of processes Chasm didn't start, when
/// `sidebar.outside_processes` is `all`: at the end of their live
/// worktree's card, or in a card of their removed one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Strays {
    live: Vec<(WorktreeRef, Vec<StrayLine>)>,
    removed: Vec<(GoneWorktree, Vec<StrayLine>)>,
}

impl Strays {
    pub fn of(s: &JobsSnapshot, now_ms: i64, listed: OutsideProcesses) -> Self {
        let mut strays = Self::default();
        if listed != OutsideProcesses::All {
            return strays;
        }
        let shared = shared_ports(&s.jobs);
        for job in &s.jobs {
            let (JobOwner::Stray {}, Some(w)) = (&job.owner, &job.worktree) else {
                continue;
            };
            let gone = s.removed.iter().find(|g| g.worktree == *w);
            let line = StrayLine {
                pid: job.pid,
                start_us: job.start_us,
                command: job.command.clone(),
                more: job.procs.len().saturating_sub(1),
                ports: ordered(line_ports(job, &shared).collect()),
                chip: Chip::of(s, job, now_ms),
            };
            let lines = match gone {
                Some(gone) => match strays.removed.iter_mut().find(|(g, _)| g == gone) {
                    Some((_, lines)) => lines,
                    None => &mut strays.removed.push_mut((gone.clone(), Vec::new())).1,
                },
                None => match strays.live.iter_mut().find(|(k, _)| k == w) {
                    Some((_, lines)) => lines,
                    None => &mut strays.live.push_mut((w.clone(), Vec::new())).1,
                },
            };
            lines.push(line);
        }
        let by_start = |l: &StrayLine| (l.start_us, l.pid);
        for (_, lines) in &mut strays.live {
            lines.sort_by_key(by_start);
        }
        for (_, lines) in &mut strays.removed {
            lines.sort_by_key(by_start);
        }
        strays
            .live
            .sort_by(|a, b| (&a.0.project, &a.0.path).cmp(&(&b.0.project, &b.0.path)));
        strays.removed.sort_by(|a, b| {
            (&a.0.worktree.project, &a.0.worktree.path)
                .cmp(&(&b.0.worktree.project, &b.0.worktree.path))
        });
        strays
    }

    /// The stray lines of a live worktree.
    pub fn of_worktree(&self, worktree: &WorktreeRef) -> &[StrayLine] {
        (self.live.iter())
            .find(|(w, _)| w == worktree)
            .map_or(&[], |(_, l)| l)
    }

    /// The stray lines of a removed worktree.
    pub fn of_removed(&self, gone: &GoneWorktree) -> &[StrayLine] {
        (self.removed.iter())
            .find(|(g, _)| g == gone)
            .map_or(&[], |(_, l)| l)
    }

    /// What decides which cards the sidebar lists: the live worktrees
    /// with strays, and the removed ones.
    pub fn shape(&self) -> StrayShape {
        (
            self.live.iter().map(|(w, _)| w.clone()).collect(),
            self.removed.iter().map(|(g, _)| g.clone()).collect(),
        )
    }
}

/// What the status bar shows of the jobs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusItem {
    /// The machine it is of.
    pub host: HostId,
    pub total: String,
    pub pressure: Option<MemoryPressure>,
}

/// Why the agent's process can't be stopped now, if it can't: nothing
/// runs, it is being stopped, it works or waits on the user, a subagent
/// of its works, or a command it started runs.
pub fn stop_blocker(row: &AgentRow, s: Option<&JobsSnapshot>) -> Option<String> {
    use chasm_protocol::SessionStatus;
    if row.stop.is_some() {
        return Some("stopping".to_owned());
    }
    if !matches!(
        row.status,
        SessionStatus::Idle {} | SessionStatus::Working {} | SessionStatus::Blocked {}
    ) {
        return Some("not running".to_owned());
    }
    if row.status != (SessionStatus::Idle {}) || row.open_request.is_some() {
        return Some("mid-turn".to_owned());
    }
    if row.queued > 0 {
        return Some("prompt queued".to_owned());
    }
    if !row.subagents.is_empty() {
        return Some(crate::fmt::plural(
            row.subagents.len(),
            "agent working",
            "agents working",
        ));
    }
    if let Some(cmd) = &row.background {
        return Some(format!("{} is running", short_command(cmd)));
    }
    let command = s.and_then(|s| of_agent(s, row.id).find(|j| j.role == JobRole::Command {}));
    command.map(|j| format!("{} is running", short_command(&j.command)))
}

/// `command` as a menu's hint names it: on one line, each path as its
/// file name, cut before the word that would pass [`SHORT_COMMAND`].
fn short_command(command: &str) -> String {
    let mut short = String::new();
    // A line continued with a backslash is one line.
    for word in command.split_whitespace().filter(|w| *w != "\\") {
        let word = match word.trim_end_matches('/').rsplit_once('/') {
            Some((_, name)) if !name.is_empty() => name,
            _ => word,
        };
        if !short.is_empty() && short.chars().count() + 1 + word.chars().count() > SHORT_COMMAND {
            short.push_str(" …");
            break;
        }
        if !short.is_empty() {
            short.push(' ');
        }
        short.push_str(word);
    }
    short
}

/// The most characters [`short_command`] keeps of a command, at least
/// its first word.
const SHORT_COMMAND: usize = 16;

/// The agents idle and waiting on nothing, which could be stopped now,
/// among `rows`; with what stopping them frees.
pub fn idle_agents<'a>(
    rows: impl IntoIterator<Item = &'a AgentRow>,
    s: &JobsSnapshot,
) -> (Vec<(SessionId, Option<RunSeq>)>, u64) {
    let mut ids = Vec::new();
    let mut frees = 0;
    for row in rows {
        let Some(rt) = runtime(s, row.id) else {
            continue;
        };
        if row.disposition.is_some()
            || row.needs_you
            || row.usage_limit.is_some()
            || stop_blocker(row, Some(s)).is_some()
        {
            continue;
        }
        ids.push((row.id, rt.run));
        frees += rt.footprint;
    }
    (ids, frees)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The renderer is `vendor/gpui_apple`, whose texture for paths is as
    /// large as what is drawn. gpui's own takes 109 MB in a window filling a
    /// 6K display, from the first graph in the status bar on.
    #[test]
    fn the_vendored_renderer_draws_the_app() {
        let lock = include_str!("../../../../Cargo.lock");
        let mut packages = lock.split("[[package]]");
        let renderer = packages
            .find(|p| p.contains("name = \"gpui_apple\"\n"))
            .expect("gpui's renderer for macOS");
        assert!(!renderer.contains("source = "), "{renderer}");
    }

    #[test]
    fn app_parts_add_up_to_the_footprint() {
        use chasm_run::sample::OwnMemory;
        let sum = |b: &AppBreakdown| b.parts().iter().map(|p| p.2).sum::<u64>() + b.freed;
        let own = OwnMemory {
            footprint: 1000,
            surfaces: 300,
            graphics: 100,
            heap: 400,
            heap_charged: 550,
        };
        let b = AppBreakdown::of(own, 120, 30);
        assert_eq!(
            b,
            AppBreakdown {
                total: 1000,
                windows: 300,
                gpu: 100,
                terminals: 120,
                images: 30,
                data: 250,
                freed: 150,
                other: 50,
            }
        );
        // Counts past what the heap or the footprint hold are cut to fit,
        // and the allocator's charge can trail what it handed out.
        for (own, terminals, images) in [
            (OwnMemory { heap: 100, ..own }, 120, 30),
            (
                OwnMemory {
                    footprint: 500,
                    ..own
                },
                120,
                30,
            ),
            (
                OwnMemory {
                    heap_charged: 10,
                    ..own
                },
                0,
                900,
            ),
            (OwnMemory::default(), 5, 5),
        ] {
            let b = AppBreakdown::of(own, terminals, images);
            assert_eq!(sum(&b), own.footprint, "{b:?}");
            assert!(b.terminals + b.images + b.data <= own.heap, "{b:?}");
        }
        let b = AppBreakdown::of(OwnMemory { heap: 100, ..own }, 120, 30);
        assert_eq!((b.terminals, b.images, b.data), (100, 0, 0));
    }

    #[test]
    fn freed_memory_is_apart_from_what_the_app_uses() {
        const MB: u64 = 1 << 20;
        let b = AppBreakdown {
            total: 372 * MB,
            windows: 170 * MB,
            gpu: 21 * MB,
            terminals: 17 * MB,
            images: MB,
            data: 32 * MB,
            freed: 128 * MB,
            other: 3 * MB,
        };
        assert_eq!(b.in_use(), 244 * MB);
        assert!(b.parts().iter().all(|p| p.0 != "Freed"));
        // The popover draws again when memory is freed or taken back,
        // though no part in use changed.
        let returned = AppBreakdown {
            total: b.total - 100 * MB,
            freed: b.freed - 100 * MB,
            ..b
        };
        assert_eq!(returned.in_use(), b.in_use());
        assert_ne!(returned.summary(), b.summary());
    }

    const MB: u64 = 1024 * 1024;

    pub(crate) fn job(owner: JobOwner, role: JobRole, pid: i32, footprint: u64) -> Job {
        Job {
            owner,
            worktree: None,
            role,
            run: None,
            pid,
            start_us: 1,
            pgid: pid,
            command: format!("cmd{pid}"),
            procs: Vec::new(),
            cpu: Some(1.),
            cpu5: None,
            footprint,
            growing: false,
            runaway: None,
            dismissed: false,
            ports: Vec::new(),
        }
    }

    fn runaway(mut j: Job, kind: RunawayKind, over: f32) -> Job {
        j.runaway = Some(chasm_protocol::Runaway {
            kind,
            since_ms: 0,
            over,
        });
        j
    }

    pub(crate) fn snapshot(jobs: Vec<Job>, pressure: Option<MemoryPressure>) -> JobsSnapshot {
        JobsSnapshot {
            daemon_footprint: None,
            sampled_at_ms: 0,
            host: chasm_protocol::Host {
                cpus: 8,
                memory: 16 * 1024 * MB,
                used: None,
                pressure,
            },
            jobs,
            removed: Vec::new(),
        }
    }

    #[test]
    fn runaways_are_listed_to_stop_first_then_by_memory() {
        let session = crate::sidebar::menu::tests::row(chasm_protocol::SessionStatus::Idle {}).id;
        let agent = JobOwner::Agent { session };
        let mut dismissed = runaway(
            job(JobOwner::Stray {}, JobRole::Stray {}, 5, 900 * MB),
            RunawayKind::Memory {},
            2.,
        );
        dismissed.dismissed = true;
        let s = snapshot(
            vec![
                job(agent.clone(), JobRole::Runtime {}, 1, 2000 * MB),
                job(agent.clone(), JobRole::Command {}, 2, 300 * MB),
                job(JobOwner::Stray {}, JobRole::Stray {}, 3, 500 * MB),
                runaway(
                    job(agent, JobRole::Command {}, 4, 10 * MB),
                    RunawayKind::Cpu {},
                    2.,
                ),
                dismissed,
            ],
            None,
        );
        let order: Vec<i32> = to_stop(&s).iter().map(|j| j.pid).collect();
        // Never the agent's runtime, which its agent's Stop ends.
        assert_eq!(order, [4, 5, 3, 2]);
    }

    #[test]
    fn chips_that_draw_the_same_are_equal_however_far_over() {
        let session = crate::sidebar::menu::tests::row(chasm_protocol::SessionStatus::Idle {}).id;
        let at = |over, footprint| {
            let mut j = runaway(
                job(
                    JobOwner::Agent { session },
                    JobRole::Runtime {},
                    1,
                    footprint,
                ),
                RunawayKind::Memory {},
                over,
            );
            j.worktree = Some(WorktreeRef {
                project: ProjectId("p".into()),
                path: "/a".into(),
            });
            Chips::of(&snapshot(vec![j], None), 0)
        };
        assert_eq!(at(1.5, 6 * 1024 * MB), at(1.51, 6 * 1024 * MB + MB));
        assert_ne!(at(1.5, 6 * 1024 * MB), at(2.5, 10 * 1024 * MB));
    }

    #[test]
    fn ports_go_to_their_lines_pages_first_and_strays_to_their_cards() {
        use chasm_protocol::{GoneWorktree, Port};
        let session = crate::sidebar::menu::tests::row(chasm_protocol::SessionStatus::Idle {}).id;
        let terminal: TerminalId = "01JEB6Q8Z3M4N5P6Q7R8S9T004".parse().unwrap();
        let port = |port, web| Port {
            port,
            web,
            named_url: None,
        };
        let wt = |path: &str| WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        };
        let mut cmd = job(JobOwner::Agent { session }, JobRole::Command {}, 2, MB);
        cmd.ports = vec![port(9229, Some(false)), port(6006, Some(true))];
        let mut fg = job(
            JobOwner::Terminal { terminal },
            JobRole::Foreground {},
            3,
            MB,
        );
        // The same port as the command's page, not one itself: listed
        // once, as a page.
        fg.ports = vec![port(3000, None), port(6006, Some(false))];
        let mut stray = job(JobOwner::Stray {}, JobRole::Command {}, 4, MB);
        stray.worktree = Some(wt("/a"));
        stray.ports = vec![port(8000, None)];
        let mut gone = job(JobOwner::Stray {}, JobRole::Command {}, 5, MB);
        gone.worktree = Some(wt("/old"));
        let mut s = snapshot(vec![cmd, fg, stray, gone], None);
        s.removed = vec![GoneWorktree {
            worktree: wt("/old"),
            branch: Some("old".into()),
        }];
        let ports = Ports::of(&s);
        let numbers = |p: Vec<LinePort>| p.iter().map(|p| p.listener.port).collect::<Vec<_>>();
        // A web page first, then the agent's tab's terminal's.
        assert_eq!(
            numbers(ports.agent(session, &[terminal])),
            [6006, 3000, 9229]
        );
        assert_eq!(numbers(ports.agent(session, &[])), [6006, 9229]);
        assert_eq!(numbers(ports.window(&[terminal])), [3000, 6006]);
        assert!(ports.agent(session, &[terminal])[0].is_web());
        let strays = Strays::of(&s, 0, OutsideProcesses::All);
        assert_eq!(strays.of_worktree(&wt("/a"))[0].pid, 4);
        assert_eq!(
            numbers(strays.of_worktree(&wt("/a"))[0].ports.clone()),
            [8000]
        );
        // The removed worktree's process is in its card, not a live one's.
        assert!(strays.of_worktree(&wt("/old")).is_empty());
        let (live, removed) = strays.shape();
        assert_eq!(live, [wt("/a")]);
        assert_eq!(removed[0].worktree, wt("/old"));
        assert_eq!(strays.of_removed(&removed[0])[0].pid, 5);
        // Every port once per job, for the palette.
        let every: Vec<u16> = Ports::every(&s)
            .iter()
            .map(|(p, _)| p.listener.port)
            .collect();
        assert_eq!(every, [6006, 3000, 6006, 8000, 9229]);
    }

    #[test]
    fn shared_ports_keep_named_actions_but_only_unique_ports_preview_on_loopback() {
        let session = crate::sidebar::menu::tests::row(chasm_protocol::SessionStatus::Idle {}).id;
        let server = |pid, path: &str, name: Option<&str>| {
            let mut j = job(JobOwner::Agent { session }, JobRole::Command {}, pid, MB);
            j.worktree = Some(WorktreeRef {
                project: ProjectId("demo".into()),
                path: path.into(),
            });
            j.ports.push(chasm_protocol::Port {
                port: 5173,
                web: Some(true),
                named_url: name.map(str::to_owned),
            });
            j
        };
        let a = "http://a.demo.localhost:40000";
        let b = "http://b.demo.localhost:40000";
        let s = snapshot(
            vec![
                server(1, "/a", None),
                server(2, "/a", Some(a)),
                server(3, "/b", Some(b)),
            ],
            None,
        );
        let ports = Ports::of(&s).agent(session, &[]);
        assert_eq!(
            ports.iter().map(LinePort::external_url).collect::<Vec<_>>(),
            [a, b]
        );
        assert_eq!(ports[0].job.0, 2);
        assert!(ports.iter().all(|p| p.preview_url().is_none()));
        assert_eq!(Ports::every(&s).len(), 2);

        let mut changing = snapshot(vec![server(1, "/a", None)], None);
        let cached = Ports::every(&changing).remove(0).0;
        changing.jobs.push(server(2, "/b", None));
        assert!(Ports::every(&changing).is_empty());
        assert_eq!(
            displayed_ports(&changing.jobs[0], &shared_ports(&changing.jobs)).count(),
            1
        );
        assert!(!cached.is_current(&changing));
        changing.jobs.pop();
        assert!(cached.is_current(&changing));

        let mut other = server(3, "/b", None);
        other.owner = JobOwner::Stray {};
        other.ports[0].web = None;
        let s = snapshot(vec![server(2, "/a", Some(a)), other], None);
        assert!(Ports::of(&s).agent(session, &[])[0].preview_url().is_none());
        assert_eq!(Ports::every(&s).len(), 1);

        let s = snapshot(vec![server(2, "/a", Some(a))], None);
        let mut p = Ports::of(&s).agent(session, &[]).remove(0);
        assert_eq!(p.preview_url().as_deref(), Some("http://localhost:5173"));
        for web in [None, Some(false)] {
            p.listener.web = web;
            assert!(!p.is_web());
            assert_eq!(p.can_open(), web.is_none());
            assert_eq!(p.external_url(), "http://localhost:5173");
        }
        p.listener.web = Some(true);
        p.listener.named_url = Some(a.replace(".localhost", ".localhost.example"));
        assert_eq!(p.external_url(), "http://localhost:5173");
        p.listener.named_url = Some(a.replace("a.demo", "a..demo"));
        assert_eq!(p.external_url(), "http://localhost:5173");
    }

    #[test]
    fn processes_outside_chasm_get_lines_only_when_all_are_listed() {
        let wt = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/a".into(),
        };
        let stray = |pid| {
            let mut j = job(JobOwner::Stray {}, JobRole::Stray {}, pid, MB);
            j.worktree = Some(wt.clone());
            j
        };
        let mut server = stray(1);
        server.ports = vec![chasm_protocol::Port {
            port: 8000,
            web: None,
            named_url: None,
        }];
        let hot = runaway(stray(2), RunawayKind::Cpu {}, 2.);
        // An agent with two servers below it.
        let mut quiet = stray(3);
        quiet.procs = (3..6)
            .map(|pid| chasm_protocol::JobProc {
                pid,
                name: "node".into(),
                footprint: MB,
            })
            .collect();
        assert_eq!(
            stop_parts(&quiet),
            ("Stop cmd3 and what it started".into(), "3 processes".into())
        );
        // In a removed worktree, which shows nowhere else.
        let mut left = stray(7);
        left.worktree = Some(WorktreeRef {
            project: ProjectId("p".into()),
            path: "/old".into(),
        });
        let mut s = snapshot(vec![server, hot, quiet, left], None);
        s.removed = vec![chasm_protocol::GoneWorktree {
            worktree: WorktreeRef {
                project: ProjectId("p".into()),
                path: "/old".into(),
            },
            branch: None,
        }];
        let all = Strays::of(&s, 0, OutsideProcesses::All);
        assert_eq!(all.of_removed(&s.removed[0])[0].pid, 7);
        let pids = |listed| -> Vec<(i32, usize)> {
            let strays = Strays::of(&s, 0, listed);
            (strays.of_worktree(&wt).iter())
                .map(|l| (l.pid, l.more))
                .collect()
        };
        assert_eq!(pids(OutsideProcesses::All), [(1, 0), (2, 0), (3, 2)]);
        assert!(pids(OutsideProcesses::None).is_empty());
        // By default none get a line, a removed worktree's either, and no
        // card of their own.
        let none = Strays::of(&s, 0, OutsideProcesses::default());
        assert!(none.shape().0.is_empty() && none.shape().1.is_empty());
    }

    #[test]
    fn chips_go_to_their_agent_terminal_and_project_worst_first() {
        let session = crate::sidebar::menu::tests::row(chasm_protocol::SessionStatus::Idle {}).id;
        let terminal: TerminalId = "01JEB6Q8Z3M4N5P6Q7R8S9T004".parse().unwrap();
        let other: TerminalId = "01JEB6Q8Z3M4N5P6Q7R8S9T005".parse().unwrap();
        let agent = JobOwner::Agent { session };
        let worktree = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/a".into(),
        };
        let mut rt = runaway(
            job(agent.clone(), JobRole::Runtime {}, 1, 3 * 1024 * MB),
            RunawayKind::Memory {},
            1.5,
        );
        rt.worktree = Some(worktree.clone());
        rt.growing = true;
        let mut cmd = runaway(
            job(agent.clone(), JobRole::Command {}, 2, MB),
            RunawayKind::Cpu {},
            3.,
        );
        cmd.cpu5 = Some(250.);
        let term = runaway(
            job(
                JobOwner::Terminal { terminal },
                JobRole::Foreground {},
                3,
                MB,
            ),
            RunawayKind::Cpu {},
            1.1,
        );
        let calm = job(
            JobOwner::Terminal { terminal: other },
            JobRole::Shell {},
            4,
            MB,
        );
        let s = snapshot(vec![rt, cmd, term, calm], Some(MemoryPressure::Critical {}));
        let chips = Chips::of(&s, 0);
        // The agent's own command is worse than its runtime.
        let own = chips.agent(session, &[]).unwrap();
        assert_eq!(own.label, "250%");
        assert_eq!(
            own.target,
            ChipTarget::Job {
                pid: 2,
                start_us: 1
            }
        );
        assert!(!own.red);
        // A terminal of its tab shows on its line too, if worse.
        assert_eq!(chips.agent(session, &[terminal]).unwrap().label, "250%");
        assert_eq!(chips.window(&[terminal]).unwrap().label, "1%");
        assert_eq!(chips.window(&[other]), None);
        // The folded project shows its worst; under pressure, memory is red.
        let p = chips.project(&worktree.project).unwrap();
        assert!(p.red);
        assert_eq!(p.label, "3.0 GB\u{200a}↑");
        assert_eq!(p.target, ChipTarget::Agent(session));
        assert!(
            p.tip
                .ends_with("the Mac is short of memory · click for the agent's menu"),
            "{}",
            p.tip
        );
    }

    #[test]
    fn only_quiet_idle_agents_are_offered_to_stop() {
        use crate::sidebar::menu::tests::row;
        use chasm_protocol::SessionStatus;
        let idle = row(SessionStatus::Idle {});
        let s = snapshot(
            vec![job(
                JobOwner::Agent { session: idle.id },
                JobRole::Runtime {},
                1,
                300 * MB,
            )],
            None,
        );
        assert_eq!(stop_blocker(&idle, Some(&s)), None);
        assert_eq!(idle_agents([&idle], &s), (vec![(idle.id, None)], 300 * MB));
        let working = AgentRow {
            status: SessionStatus::Working {},
            ..idle.clone()
        };
        assert_eq!(
            stop_blocker(&working, Some(&s)).as_deref(),
            Some("mid-turn")
        );
        let needs = AgentRow {
            needs_you: true,
            ..idle.clone()
        };
        assert_eq!(idle_agents([&needs], &s).0, Vec::new());
        let mut with_cmd = s.clone();
        let mut cmd = job(
            JobOwner::Agent { session: idle.id },
            JobRole::Command {},
            2,
            MB,
        );
        cmd.command = "npm test".into();
        with_cmd.jobs.push(cmd);
        assert_eq!(
            stop_blocker(&idle, Some(&with_cmd)).as_deref(),
            Some("npm test is running")
        );
        assert_eq!(idle_agents([&idle], &with_cmd).0, Vec::new());
        // A command's paths name their files, and a long one is cut.
        with_cmd.jobs.last_mut().unwrap().command =
            "/opt/node/bin/node /Users/someone/code/tool/packages/mcp/dist/index.js --port 4000 --verbose"
                .into();
        assert_eq!(
            stop_blocker(&idle, Some(&with_cmd)).as_deref(),
            Some("node index.js … is running")
        );
        let background = AgentRow {
            background: Some("cd /tmp/x &&\n  npm run dev".into()),
            ..idle.clone()
        };
        assert_eq!(
            stop_blocker(&background, None).as_deref(),
            Some("cd x && npm run … is running")
        );
        with_cmd
            .jobs
            .push(job(JobOwner::Stray {}, JobRole::Stray {}, 9, 900 * MB));
        with_cmd.daemon_footprint = Some(42 * MB);
        let summary = Memory::of(&with_cmd, Some(168 * MB)).summary();
        assert_eq!(summary.app.as_deref(), Some("168 MB"));
        assert_eq!(summary.daemon, "42 MB");
        assert_eq!(summary.work, "301 MB");
        assert_eq!(summary.total, "511 MB");
        assert_eq!(
            Memory::of(&with_cmd, Some(168 * MB))
                .status(HostId::Local, None)
                .total,
            summary.total
        );
    }

    #[test]
    fn memory_summary_distinguishes_unavailable_processes_from_no_jobs() {
        let summary = Memory::of(&snapshot(Vec::new(), None), None).summary();
        assert_eq!(summary.app.as_deref(), Some("Unavailable"));
        assert_eq!(summary.daemon, "Unavailable");
        assert_eq!(summary.work, "0 B");
        assert_eq!(summary.total, "Unavailable");
        let s = snapshot(Vec::new(), Some(MemoryPressure::Critical {}));
        let m = Memory::of(&s, Some(221 * MB));
        assert_eq!(m.status(HostId::Local, s.host.pressure).total, "—");
        assert_eq!(m.summary().app.as_deref(), Some("221 MB"));
        let s = JobsSnapshot {
            daemon_footprint: Some(68 * MB),
            ..s
        };
        let m = Memory::of(&s, Some(221 * MB));
        assert_eq!(m.status(HostId::Local, s.host.pressure).total, "289 MB");
        assert_eq!(
            m.status(HostId::Local, s.host.pressure).pressure,
            s.host.pressure
        );
    }

    #[test]
    fn a_servers_memory_leaves_this_machines_app_out() {
        let s = JobsSnapshot {
            daemon_footprint: Some(68 * MB),
            ..snapshot(Vec::new(), None)
        };
        let m = Memory::of_server(&s);
        assert_eq!(m.status(HostId::Local, None).total, "68 MB");
        assert_eq!(m.summary().app, None);
        assert_eq!(m.summary().overhead, "68 MB");
    }
}
