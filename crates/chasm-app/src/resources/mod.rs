//! What Chasm's processes use, from chasmd's `Jobs` topic: the formats its
//! numbers show in, what the views ask of a snapshot, and the runaway
//! chips the sidebar draws.
//!
//! The sidebar takes only its chips ([`Chips`]) and the hovered agent's
//! memory, so a sample that changes neither draws nothing there. The
//! status bar takes its item ([`StatusItem`]); the hover cards and the
//! Processes popover, which show every number, draw from the snapshot.

pub mod view;

use std::rc::Rc;

use chasm_model::{RunSeq, SessionId, TerminalId};
use chasm_protocol::{
    Job, JobOwner, JobRole, JobsSnapshot, MemoryPressure, ProjectId, RunawayKind, WorktreeRef,
};
use gpui::{App, Global};

use crate::sidebar::SidebarModel;
use crate::sidebar::model::AgentRow;

/// Memory as the app shows it: "412 MB" below a gigabyte, "8.4 GB" below
/// ten, then "12 GB".
pub fn mem(bytes: u64) -> String {
    let mb = bytes as f64 / (1024. * 1024.);
    if mb < 1. {
        "<1 MB".to_owned()
    } else if mb < 1023.5 {
        format!("{} MB", mb.round())
    } else if mb < 10_188.8 {
        format!("{:.1} GB", mb / 1024.)
    } else {
        format!("{} GB", (mb / 1024.).round())
    }
}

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
#[derive(Default)]
pub struct Latest {
    pub jobs: Option<Rc<JobsSnapshot>>,
    pub model: Rc<SidebarModel>,
}

impl Global for Latest {}

impl Latest {
    pub fn get(cx: &App) -> Option<Rc<JobsSnapshot>> {
        cx.try_global::<Self>().and_then(|l| l.jobs.clone())
    }

    pub fn model(cx: &App) -> Rc<SidebarModel> {
        cx.try_global::<Self>()
            .map(|l| l.model.clone())
            .unwrap_or_default()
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

/// What Chasm's own jobs use, strays not counted.
pub fn chasm_total(s: &JobsSnapshot) -> u64 {
    (s.jobs.iter())
        .filter(|j| j.owner != JobOwner::Stray {})
        .map(|j| j.footprint)
        .sum()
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
                let m = mem(job.footprint);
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

/// What the status bar shows of the jobs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusItem {
    /// Chasm's total memory.
    pub total: String,
    /// A runaway anywhere.
    pub hot: bool,
    /// macOS is short of memory.
    pub pressure: bool,
}

impl StatusItem {
    pub fn of(s: &JobsSnapshot) -> Self {
        Self {
            total: mem(chasm_total(s)),
            hot: s.jobs.iter().any(|j| j.runaway.is_some()),
            pressure: under_pressure(s),
        }
    }
}

/// Why the agent's process can't be stopped now, if it can't: nothing
/// runs, it is being stopped, it works or waits on the user, or a command
/// it started runs.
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
    if let Some(cmd) = &row.background {
        return Some(format!("{cmd} is running"));
    }
    let command = s.and_then(|s| of_agent(s, row.id).find(|j| j.role == JobRole::Command {}));
    command.map(|j| format!("{} is running", j.command))
}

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
        if row.disposition.is_some() || row.needs_you || stop_blocker(row, Some(s)).is_some() {
            continue;
        }
        ids.push((row.id, rt.run));
        frees += rt.footprint;
    }
    (ids, frees)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_and_cpu_read_as_the_prototype_writes_them() {
        let mb = 1024 * 1024;
        assert_eq!(mem(0), "<1 MB");
        assert_eq!(mem(412 * mb), "412 MB");
        assert_eq!(mem(8 * 1024 * mb + 410 * mb), "8.4 GB");
        assert_eq!(mem(12 * 1024 * mb), "12 GB");
        assert_eq!(mem(1023 * mb + mb * 3 / 4), "1.0 GB");
        assert_eq!(cpu(0.2), "<1%");
        assert_eq!(cpu(64.4), "64%");
        assert_eq!(cpu(411.6), "412%");
    }

    const MB: u64 = 1024 * 1024;

    fn job(owner: JobOwner, role: JobRole, pid: i32, footprint: u64) -> Job {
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

    fn snapshot(jobs: Vec<Job>, pressure: Option<MemoryPressure>) -> JobsSnapshot {
        JobsSnapshot {
            sampled_at_ms: 0,
            host: chasm_protocol::Host {
                cpus: 8,
                memory: 16 * 1024 * MB,
                used: None,
                pressure,
            },
            jobs,
        }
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
        // Chasm's total leaves out what it didn't start.
        with_cmd
            .jobs
            .push(job(JobOwner::Stray {}, JobRole::Stray {}, 9, 900 * MB));
        assert_eq!(chasm_total(&with_cmd), 301 * MB);
    }

    #[test]
    fn a_runaway_says_how_long_it_has_run_away() {
        assert_eq!(for_how_long(0, 20_000), None);
        assert_eq!(for_how_long(0, 14 * 60_000), Some("14 min".to_owned()));
        assert_eq!(for_how_long(0, 3 * 3_600_000), Some("3 h".to_owned()));
    }
}
