//! How the jobs draw: the runaway chip, a worktree's table of processes
//! (its hover card, and each worktree in the Processes popover), the
//! status bar's resources tooltip and the popover.

use std::cell::Cell;
use std::rc::Rc;

use chasm_config::OutsideProcesses;
use chasm_model::{RunSeq, SessionId, TerminalId};
use chasm_protocol::{
    Job, JobOwner, JobRole, JobsSnapshot, RunawayKind, SessionStatus, WorktreeRef,
};
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, EntityId, FontWeight, IntoElement, ParentElement,
    Pixels, Render, Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::*,
};

use super::{Chip, cpu, mem};
use crate::icons::{Icon, icon, status_icon};
use crate::sidebar;
use crate::sidebar::model::{AgentRow, ProjectGroup, SidebarModel, WorktreeGroup};
use crate::style;
use crate::style::Typed as _;

/// The hover card's width.
pub const CARD_WIDTH: f32 = 380.;
/// The popover's width.
pub const POPOVER_WIDTH: f32 = 430.;

pub const CPU_NOTE: &str = "CPU is a share of one core, so 400% is four cores. An idle agent is \
                            stopped after an hour unless a command it started still runs.";

/// A runaway's chip: its gauge or memory icon and number, or the icon
/// alone (`bare`) on a folded project's heading. Callers attach the click.
pub fn chip(id: impl Into<SharedString>, chip: &Chip, bare: bool) -> Stateful<Div> {
    let color = if chip.red {
        style::fail()
    } else {
        style::hot()
    };
    let glyph = match chip.kind {
        RunawayKind::Cpu {} => Icon::Gauge,
        RunawayKind::Memory {} => Icon::Memory,
    };
    let tip = SharedString::from(chip.tip.clone());
    div()
        .id(id.into())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(style::r(3.))
        .h(style::r(18.))
        .when(bare, |d| d.w(style::r(20.)))
        .when(!bare, |d| d.pl(style::r(4.)).pr(style::r(5.)))
        .rounded(style::r(9.))
        .ty(style::ty::CAPTION.mono())
        .text_color(color)
        .bg(style::alpha(color, 0.15))
        .hover(move |s| s.bg(style::alpha(color, 0.26)))
        .cursor_pointer()
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .child(icon(glyph, style::icon::I11).text_color(color))
        .when(!bare, |d| d.child(SharedString::from(chip.label.clone())))
}

/// A number cell: CPU 40 px wide or memory 54, in mono, coloured when its
/// job runs away by that measure.
fn cell(text: String, width: f32, hot: Option<Rgba>) -> Div {
    div()
        .flex_none()
        .w(style::r(width))
        .flex()
        .justify_end()
        .ty(style::ty::MICRO.mono())
        .text_color(hot.unwrap_or(style::muted()))
        .when(hot.is_some(), |d| d.font_weight(FontWeight::SEMIBOLD))
        .child(SharedString::from(text))
}

/// The colour of `job`'s cell for `kind`, if it runs away by it.
fn heat(s: &JobsSnapshot, job: Option<&Job>, kind: RunawayKind) -> Option<Rgba> {
    let job = job?;
    let r = job.runaway.as_ref().filter(|r| r.kind == kind)?;
    Some(
        if super::red(s, job) && (r.kind == RunawayKind::Memory {}) {
            style::fail()
        } else {
            style::hot()
        },
    )
}

fn numbers(s: &JobsSnapshot, job: Option<&Job>, share: Option<f32>, bytes: u64) -> [Div; 2] {
    [
        cell(
            share.map_or_else(String::new, cpu),
            40.,
            heat(s, job, RunawayKind::Cpu {}),
        ),
        cell(mem(bytes), 54., heat(s, job, RunawayKind::Memory {})),
    ]
}

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::r(7.))
        .min_h(style::r(22.))
        .ty(style::ty::LABEL)
        .text_color(style::text2())
}

fn kid() -> Div {
    row()
        .pl(style::r(21.))
        .min_h(style::r(20.))
        .text_color(style::muted())
}

/// A row's name: it takes the room left, cut short with an ellipsis.
fn name(text: impl Into<SharedString>, mono: bool) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .when(mono, |d| d.ty(style::ty::MICRO.mono()))
        .child(text.into())
}

fn tag(text: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex_none()
        .ty(style::ty::MICRO)
        .text_color(color)
        .child(text.into())
}

fn lead(glyph: impl IntoElement) -> Div {
    div()
        .flex_none()
        .w(style::r(14.))
        .flex()
        .justify_center()
        .text_color(style::muted())
        .child(glyph)
}

/// The ports `jobs` listen on, web pages first, in mono: a web page's in
/// the accent, opening on a click as `links`.
fn ports<'a>(jobs: impl IntoIterator<Item = &'a Job>, links: bool) -> Option<Div> {
    let mut all: Vec<(&Job, &chasm_protocol::Port)> = jobs
        .into_iter()
        .flat_map(|j| j.ports.iter().map(move |p| (j, p)))
        .collect();
    // Each port once, a page if any of its jobs serves one.
    all.sort_by_key(|(_, p)| (p.port, p.web != Some(true)));
    all.dedup_by_key(|(_, p)| p.port);
    all.sort_by_key(|(_, p)| (p.web != Some(true), p.port));
    if all.is_empty() {
        return None;
    }
    let tags = all.into_iter().map(|(j, p)| {
        let web = p.web == Some(true);
        let label = div()
            .id(SharedString::from(format!("res-port-{}-{}", j.pid, p.port)))
            .text_color(if web { style::accent() } else { style::muted() })
            .child(SharedString::from(format!(":{}", p.port)));
        let url = format!("http://localhost:{}", p.port);
        label.when(web && links, |d| {
            d.cursor_pointer()
                .hover(|s| s.underline())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.open_url(&url);
                })
        })
    });
    Some(
        div()
            .flex_none()
            .flex()
            .gap(style::r(5.))
            .ty(style::ty::MICRO.mono())
            .children(tags),
    )
}

fn note(text: impl Into<SharedString>) -> Div {
    div()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(text.into())
}

/// What stops an agent's process from the table, where it can be.
pub type StopAgent = Rc<dyn Fn(SessionId, Option<RunSeq>, &mut Window, &mut App)>;

/// What stops a job, named by its process, from the table.
pub type StopJob = Rc<dyn Fn(&Job, &mut Window, &mut App)>;

/// The table's Stops, where the user can act.
#[derive(Clone)]
pub struct Stops {
    pub agent: StopAgent,
    pub job: StopJob,
}

/// What a worktree's table draws from.
pub struct Table<'a> {
    pub snapshot: &'a JobsSnapshot,
    pub project: &'a ProjectGroup,
    pub group: &'a WorktreeGroup,
    pub model: &'a SidebarModel,
    /// Stop on each agent that could be stopped now and on each job, in
    /// the popover.
    pub stop: Option<Stops>,
    /// Its web pages open on a click, in the popover.
    pub links: bool,
    /// `sidebar.outside_processes`, in the hover card: the processes
    /// outside Chasm it gives no line count in one row. `None` lists every
    /// one, in the popover.
    pub listed: Option<OutsideProcesses>,
}

impl Table<'_> {
    fn worktree(&self) -> WorktreeRef {
        WorktreeRef {
            project: self.project.id.clone(),
            path: self.group.path.clone(),
        }
    }

    /// The branch, the pull request and the diff, with the project's name
    /// first in the popover; then the path.
    fn head(&self, project: bool) -> [Div; 2] {
        let g = self.group;
        let diff = g.diff.filter(|d| d.files > 0).map(|d| {
            div()
                .flex_none()
                .flex()
                .gap(style::r(6.))
                .ty(style::ty::CAPTION.mono())
                .child(
                    div()
                        .text_color(style::run())
                        .child(format!("+{}", d.added)),
                )
                .child(
                    div()
                        .text_color(style::fail())
                        .child(format!("−{}", d.deleted)),
                )
        });
        let top = div()
            .flex()
            .items_center()
            .gap(style::r(8.))
            .text_color(style::text())
            .when(project, |d| {
                d.child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(SharedString::from(self.project.name.clone())),
                )
            })
            .child(name(g.label.clone(), true).ty(style::ty::LABEL.mono()))
            .children(
                g.pr.as_ref()
                    .map(|pr| sidebar::pr_badge(format!("res-pr-{}", g.path), pr, false)),
            )
            .children(diff);
        let path = div()
            .mt(style::r(-6.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_middle()
            .ty(style::ty::MICRO.mono())
            .text_color(style::faint())
            .child(SharedString::from(sidebar::tilde(&g.path)));
        [top, path]
    }

    /// One row per agent with its helpers and commands under it, one per
    /// shell, then what Chasm didn't start.
    fn rows(&self) -> (Vec<AnyElement>, Vec<&Job>, usize) {
        let s = self.snapshot;
        let here = self.worktree();
        let jobs: Vec<&Job> = super::in_worktree(s, &here).collect();
        let mut rows = Vec::new();
        let mut off = 0;
        let agents = self.group.agents.iter().filter(|a| a.disposition.is_none());
        for a in agents {
            let rt = jobs.iter().copied().find(|j| {
                j.owner == (JobOwner::Agent { session: a.id }) && j.role == JobRole::Runtime {}
            });
            let (glyph, color) = sidebar::agent_glyph(Some(a));
            let mut r = row()
                .child(lead(status_icon(glyph, style::icon::I12, color)))
                .child(name(sidebar::model::agent_name(Some(a)), false).flex_1());
            match rt {
                Some(rt) => {
                    if let Some(stop) = &self.stop
                        && super::stop_blocker(a, Some(s)).is_none()
                    {
                        r = r.child(stop_agent_button(a, rt, stop.agent.clone()));
                    }
                    let own = (rt.procs.iter())
                        .find(|p| p.pid == rt.pid)
                        .map_or(rt.footprint, |p| p.footprint);
                    r = r.children(numbers(s, Some(rt), rt.cpu, own));
                }
                None => {
                    if a.status != (SessionStatus::New {}) && !sidebar::has_process(a) {
                        off += 1;
                    }
                    r = r.child(
                        div()
                            .flex_none()
                            .w(style::r(101.))
                            .flex()
                            .justify_end()
                            .ty(style::ty::MICRO)
                            .text_color(style::faint())
                            .child(if sidebar::has_process(a) {
                                "starting"
                            } else {
                                "not running"
                            }),
                    );
                }
            }
            rows.push(r.into_any_element());
            let helpers = rt
                .iter()
                .flat_map(|rt| rt.procs.iter().filter(|p| p.pid != rt.pid));
            for p in helpers {
                rows.push(
                    kid()
                        .child(name(p.name.clone(), true))
                        .child(tag("with the agent", style::faint()))
                        .child(div().flex_1())
                        .child(cell(String::new(), 40., None))
                        .child(cell(mem(p.footprint), 54., None))
                        .into_any_element(),
                );
            }
            let idle = a.status == (SessionStatus::Idle {});
            let commands = (jobs.iter().copied()).filter(|j| {
                j.owner == (JobOwner::Agent { session: a.id }) && j.role == JobRole::Command {}
            });
            for j in commands {
                rows.push(
                    kid()
                        .child(name(j.command.clone(), true))
                        .when(idle, |d| {
                            d.child(tag("keeps the agent running", style::accent()))
                        })
                        .child(div().flex_1())
                        .children(self.stop_job(j))
                        .children(ports([j], self.links))
                        .children(numbers(s, Some(j), j.cpu, j.footprint))
                        .into_any_element(),
                );
            }
        }
        // A shell is one row: its foreground command, with the shell's
        // numbers included.
        let mut terminals: Vec<TerminalId> = Vec::new();
        for j in &jobs {
            if let JobOwner::Terminal { terminal } = j.owner
                && !terminals.contains(&terminal)
            {
                terminals.push(terminal);
            }
        }
        for t in terminals {
            let mine: Vec<&Job> = (jobs.iter().copied())
                .filter(|j| j.owner == JobOwner::Terminal { terminal: t })
                .collect();
            let fg = mine
                .iter()
                .copied()
                .find(|j| j.role == JobRole::Foreground {});
            let label = match (fg, self.model.shell(t)) {
                (Some(fg), _) => fg.command.clone(),
                (None, Some(shell)) => shell.name().to_owned(),
                (None, None) => mine
                    .first()
                    .map_or("shell".to_owned(), |j| j.command.clone()),
            };
            let share = mine.iter().filter_map(|j| j.cpu).reduce(|a, b| a + b);
            let bytes = mine.iter().map(|j| j.footprint).sum();
            rows.push(
                row()
                    .child(lead(
                        icon(Icon::Terminal, style::icon::I12).text_color(style::muted()),
                    ))
                    .child(name(label, true).flex_1())
                    .children(fg.and_then(|fg| self.stop_job(fg)))
                    .children(ports(mine.iter().copied(), self.links))
                    .children(numbers(s, super::worst(mine.iter().copied()), share, bytes))
                    .into_any_element(),
            );
        }
        // An agent the worktree doesn't list, as snoozed or settled: its
        // jobs count in the total, so they show.
        let listed = |id| (self.group.agents.iter()).any(|a| a.id == id && a.disposition.is_none());
        for j in &jobs {
            let JobOwner::Agent { session } = j.owner else {
                continue;
            };
            if listed(session) {
                continue;
            }
            let label = match (j.role, self.model.agents().find(|a| a.id == session)) {
                (JobRole::Runtime {}, Some(a)) => sidebar::model::agent_name(Some(a)),
                _ => j.command.clone(),
            };
            rows.push(
                row()
                    .child(lead(
                        icon(Icon::Process, style::icon::I12).text_color(style::muted()),
                    ))
                    .child(name(label, j.role != JobRole::Runtime {}).flex_1())
                    .children(self.stop_job(j))
                    .children(ports([*j], self.links))
                    .children(numbers(s, Some(j), j.cpu, j.footprint))
                    .into_any_element(),
            );
        }
        let strays = jobs
            .iter()
            .copied()
            .filter(|j| j.owner == JobOwner::Stray {});
        let (listed, counted): (Vec<&Job>, Vec<&Job>) =
            strays.partition(|j| self.listed.is_none_or(|l| super::lists(l, j)));
        for j in listed {
            rows.push(
                row()
                    .child(lead(
                        icon(Icon::Process, style::icon::I12).text_color(style::muted()),
                    ))
                    .child(name(j.command.clone(), true))
                    .when(j.procs.len() > 1, |r| {
                        r.child(tag(format!("+{}", j.procs.len() - 1), style::faint()))
                    })
                    .child(tag("outside Chasm", style::faint()))
                    .child(div().flex_1())
                    .children(self.stop_job(j))
                    .children(ports([j], self.links))
                    .children(numbers(s, Some(j), j.cpu, j.footprint))
                    .into_any_element(),
            );
        }
        if !counted.is_empty() {
            let share = counted.iter().filter_map(|j| j.cpu).reduce(|a, b| a + b);
            let bytes = counted.iter().map(|j| j.footprint).sum();
            rows.push(
                row()
                    .child(lead(
                        icon(Icon::Process, style::icon::I12).text_color(style::muted()),
                    ))
                    .child(
                        name(outside_count(counted.len()), false)
                            .flex_1()
                            .text_color(style::faint()),
                    )
                    .children(numbers(
                        s,
                        super::worst(counted.iter().copied()),
                        share,
                        bytes,
                    ))
                    .into_any_element(),
            );
        }
        (rows, jobs, off)
    }

    /// A job's Stop, where the user can act and it can be stopped.
    fn stop_job(&self, job: &Job) -> Option<Stateful<Div>> {
        let stop = self.stop.as_ref()?.job.clone();
        if !super::stoppable(job) {
            return None;
        }
        let tip = SharedString::from(super::stop_label(job));
        let job = job.clone();
        let id = format!("stop-job-{}-{}", job.pid, job.start_us);
        Some(
            stop_button(id, tip).on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                stop(&job, window, cx)
            }),
        )
    }

    /// Whether an agent, a window or a process is in the worktree.
    pub fn runs_anything(&self) -> bool {
        !self.rows().0.is_empty()
    }

    /// The table: a heading row, the rows and the worktree's totals, and
    /// a line for the agents that aren't running.
    pub fn render(&self, project: bool) -> Div {
        let (rows, jobs, off) = self.rows();
        let [top, path] = self.head(project);
        let body = if rows.is_empty() {
            note("No windows and nothing running here.")
        } else {
            let share = jobs.iter().filter_map(|j| j.cpu).reduce(|a, b| a + b);
            let bytes = jobs.iter().map(|j| j.footprint).sum();
            let th = |text: &'static str, width: f32| {
                div()
                    .flex_none()
                    .w(style::r(width))
                    .flex()
                    .justify_end()
                    .child(text)
            };
            div()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(style::border())
                .pt(style::r(6.))
                .child(
                    row()
                        .min_h(style::r(18.))
                        .ty(style::ty::MICRO)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(style::faint())
                        .child(div().flex_1().child("PROCESSES"))
                        .child(th("CPU", 40.))
                        .child(th("MEMORY", 54.)),
                )
                .children(rows)
                .child(
                    row()
                        .mt(style::r(4.))
                        .pt(style::r(5.))
                        .border_t_1()
                        .border_color(style::border())
                        .text_color(style::muted())
                        .child(div().flex_1().child("This worktree"))
                        .child(cell(share.map_or_else(String::new, cpu), 40., None))
                        .child(cell(mem(bytes), 54., None)),
                )
        };
        let off = (off > 0).then(|| {
            note(if off == 1 {
                "One agent is not running; it starts again when you send it a message.".to_owned()
            } else {
                format!(
                    "{off} agents are not running; each starts again when you send it a message."
                )
            })
        });
        div()
            .flex()
            .flex_col()
            .gap(style::r(8.))
            .child(top)
            .child(path)
            .child(body)
            .children(off)
    }
}

/// An agent's Stop, with what it frees on hover.
fn stop_agent_button(a: &AgentRow, rt: &Job, stop: StopAgent) -> Stateful<Div> {
    let (id, run) = (a.id, rt.run);
    let tip = SharedString::from(format!(
        "Stop the agent's process · frees {}",
        mem(rt.footprint)
    ));
    stop_button(format!("stop-agent-{id}"), tip).on_click(move |_: &ClickEvent, window, cx| {
        cx.stop_propagation();
        stop(id, run, window, cx)
    })
}

/// A row's Stop, which says what it stops on hover.
fn stop_button(id: String, tip: SharedString) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .flex_none()
        .h(style::r(18.))
        .px(style::r(6.))
        .flex()
        .items_center()
        .rounded(style::radius::R4)
        .border_1()
        .border_color(style::border())
        .ty(style::ty::MICRO)
        .text_color(style::muted())
        .cursor_pointer()
        .hover(|s| {
            s.text_color(style::fail())
                .border_color(style::alpha(style::fail(), 0.45))
                .bg(style::alpha(style::fail(), 0.12))
        })
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .child("Stop")
}

/// The frame of a hover card or the popover.
pub fn frame(width: f32) -> Div {
    div()
        .w(style::r(width))
        .flex()
        .flex_col()
        .gap(style::r(10.))
        .px(style::r(12.))
        .pt(style::r(10.))
        .pb(style::r(11.))
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::edge())
        .bg(style::panel2())
        .shadow(vec![
            chasm_ui::shadow(style::shadow().into(), 0., 0., 1.),
            chasm_ui::shadow(style::alpha(style::shadow(), 0.55).into(), 16., 40., 0.),
        ])
        .ty(style::ty::LABEL)
}

/// One worktree's table in the popover, as its own view: a sample that
/// changes none of what it shows doesn't draw it again.
pub struct TableView {
    shown: Option<Shown>,
    /// Its height as last drawn, the popover lays it out at: a cached
    /// view is laid out without drawing what's in it.
    height: Rc<Cell<Option<Pixels>>>,
    /// The view the popover is drawn in, told when the height changes.
    parent: EntityId,
}

struct Shown {
    key: TableKey,
    snapshot: Rc<JobsSnapshot>,
    model: Rc<SidebarModel>,
    worktree: WorktreeRef,
    /// Its project's name heads it.
    heading: bool,
    stop: Option<Stops>,
}

/// What a table shows: its numbers as written, not as sampled.
#[derive(PartialEq)]
struct TableKey {
    /// The index it names agents and shells from, by identity.
    model: usize,
    worktree: WorktreeRef,
    heading: bool,
    can_stop: bool,
    jobs: Vec<JobKey>,
    /// Each terminal's sums, then the worktree's.
    sums: Vec<(String, String)>,
}

#[derive(PartialEq)]
struct JobKey {
    owner: JobOwner,
    role: JobRole,
    run: Option<RunSeq>,
    /// What its Stop names and sends.
    pid: i32,
    start_us: u64,
    pgid: i32,
    command: String,
    cpu: String,
    mem: String,
    /// What it runs away by, and whether that shows red.
    heat: Option<(RunawayKind, bool)>,
    procs: Vec<(i32, String, String)>,
    ports: Vec<chasm_protocol::Port>,
}

impl TableKey {
    fn of(
        s: &JobsSnapshot,
        model: &Rc<SidebarModel>,
        worktree: &WorktreeRef,
        heading: bool,
        can_stop: bool,
    ) -> Self {
        let jobs: Vec<&Job> = super::in_worktree(s, worktree).collect();
        let sum = |jobs: &[&Job]| {
            let share = jobs.iter().filter_map(|j| j.cpu).reduce(|a, b| a + b);
            (
                share.map_or_else(String::new, cpu),
                mem(jobs.iter().map(|j| j.footprint).sum()),
            )
        };
        let mut terminals: Vec<TerminalId> = Vec::new();
        for j in &jobs {
            if let JobOwner::Terminal { terminal } = j.owner
                && !terminals.contains(&terminal)
            {
                terminals.push(terminal);
            }
        }
        let mut sums: Vec<(String, String)> = terminals
            .iter()
            .map(|t| {
                let mine: Vec<&Job> = (jobs.iter().copied())
                    .filter(|j| j.owner == JobOwner::Terminal { terminal: *t })
                    .collect();
                sum(&mine)
            })
            .collect();
        sums.push(sum(&jobs));
        Self {
            model: Rc::as_ptr(model) as usize,
            worktree: worktree.clone(),
            heading,
            can_stop,
            jobs: jobs
                .iter()
                .map(|j| JobKey {
                    owner: j.owner.clone(),
                    role: j.role,
                    run: j.run,
                    pid: j.pid,
                    start_us: j.start_us,
                    pgid: j.pgid,
                    command: j.command.clone(),
                    cpu: j.cpu.map_or_else(String::new, cpu),
                    mem: mem(j.footprint),
                    heat: j.runaway.as_ref().map(|r| (r.kind, super::red(s, j))),
                    procs: (j.procs.iter())
                        .map(|p| (p.pid, p.name.clone(), mem(p.footprint)))
                        .collect(),
                    ports: j.ports.clone(),
                })
                .collect(),
            sums,
        }
    }
}

impl TableView {
    /// A table whose spinners a [`crate::icons::Spinners`] with its
    /// entity as a scope draws, so that they turn without drawing it.
    pub fn new(parent: EntityId, cx: &mut Context<Self>) -> Self {
        let scope = cx.entity_id();
        cx.on_release(move |_, cx| crate::icons::forget_spin_scope(scope, cx))
            .detach();
        Self {
            shown: None,
            height: Rc::new(Cell::new(None)),
            parent,
        }
    }

    /// Its height as last drawn; `None` until it is.
    pub fn height(&self) -> Option<Pixels> {
        self.height.get()
    }

    /// Shows `worktree` of sample `s`, under its project's name if
    /// `heading`, drawn again only if that changes what it shows. `stop`,
    /// if the user can act, stops an agent or a job.
    pub fn set(
        &mut self,
        s: &Rc<JobsSnapshot>,
        model: &Rc<SidebarModel>,
        (worktree, heading): (&WorktreeRef, bool),
        stop: Option<Stops>,
        cx: &mut Context<Self>,
    ) {
        let key = TableKey::of(s, model, worktree, heading, stop.is_some());
        let changed = self.shown.as_ref().is_none_or(|w| w.key != key);
        self.shown = Some(Shown {
            key,
            snapshot: s.clone(),
            model: model.clone(),
            worktree: worktree.clone(),
            heading,
            stop,
        });
        if changed {
            cx.notify();
        }
    }
}

impl Render for TableView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(w) = &self.shown else {
            return div().into_any_element();
        };
        let found = (w.model.projects.iter())
            .find(|p| p.id == w.worktree.project)
            .and_then(|p| Some((p, p.worktrees.iter().find(|g| g.path == w.worktree.path)?)));
        let Some((project, group)) = found else {
            return div().into_any_element();
        };
        let table = Table {
            snapshot: &w.snapshot,
            project,
            group,
            model: &w.model,
            stop: w.stop.clone(),
            links: true,
            listed: None,
        };
        let (height, parent) = (self.height.clone(), self.parent);
        let content = div()
            .relative()
            .w_full()
            .flex_none()
            .pt(style::r(9.))
            .border_t_1()
            .border_color(style::border())
            .child(table.render(w.heading))
            .child(
                gpui::canvas(
                    move |bounds, window, _| {
                        if height.replace(Some(bounds.size.height)) != Some(bounds.size.height) {
                            window.on_next_frame(move |_, cx| cx.notify(parent));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        crate::icons::spin_scope(cx.entity_id(), content).into_any_element()
    }
}

/// The hover card's row for the processes outside Chasm it doesn't list.
fn outside_count(n: usize) -> String {
    match n {
        1 => "1 process outside Chasm".to_owned(),
        n => format!("{n} processes outside Chasm"),
    }
}

/// A worktree's hover card: its table, if anything runs there.
pub fn card(table: &Table) -> Option<Div> {
    table
        .runs_anything()
        .then(|| frame(CARD_WIDTH).child(table.render(false)))
}

/// The worktrees the jobs are in, by `model`'s projects, with what they
/// use; most first, to the MB, so worktrees that use about the same don't
/// trade places from one sample to the next.
pub fn by_memory<'a>(
    model: &'a SidebarModel,
    s: &JobsSnapshot,
) -> Vec<(&'a ProjectGroup, &'a WorktreeGroup, u64)> {
    let mut out = Vec::new();
    for p in &model.projects {
        for w in &p.worktrees {
            let here = WorktreeRef {
                project: p.id.clone(),
                path: w.path.clone(),
            };
            let mut jobs = super::in_worktree(s, &here).peekable();
            if jobs.peek().is_none() {
                continue;
            }
            out.push((p, w, jobs.map(|j| j.footprint).sum::<u64>()));
        }
    }
    out.sort_by_key(|w| std::cmp::Reverse(w.2 >> 20));
    out
}

/// The idle agents' line: how many, and what stopping them frees.
pub fn idle_text(n: usize, frees: u64, tail: bool) -> String {
    let who = if n == 1 {
        "One agent is".to_owned()
    } else {
        format!("{n} agents are")
    };
    if tail {
        let them = if n == 1 { "it" } else { "them" };
        format!(
            "{who} idle and waiting on nothing; stopping {them} frees {}. Click to stop {them}.",
            mem(frees)
        )
    } else {
        format!("{who} idle and waiting on nothing.")
    }
}

/// The status bar's resources tooltip: the Mac's memory, Chasm's share and
/// the worktrees by memory. Built from the latest jobs when it shows.
pub struct StatusTip {
    pub snapshot: Rc<JobsSnapshot>,
    pub model: Rc<SidebarModel>,
}

impl Render for StatusTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let s = &*self.snapshot;
        let pressure = super::under_pressure(s);
        let gb = |b: u64| b as f64 / (1024. * 1024. * 1024.);
        let memory = (s.host.memory > 0).then(|| {
            let used = s.host.used.unwrap_or(0);
            let share = (used as f64 / s.host.memory as f64).clamp(0., 1.) as f32;
            let color = if pressure {
                style::fail()
            } else {
                style::muted()
            };
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child("Memory on this Mac")
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(style::r(3.))
                                .text_color(if pressure {
                                    style::fail()
                                } else {
                                    style::text()
                                })
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(match s.host.used {
                                    Some(_) => format!("{:.1}", gb(used)),
                                    None => "?".to_owned(),
                                })
                                .child(
                                    div()
                                        .ty(style::ty::CAPTION)
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(style::faint())
                                        .child(format!("of {:.0} GB", gb(s.host.memory))),
                                ),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .h(style::r(5.))
                        .my(style::r(5.))
                        .rounded(style::r(3.))
                        .bg(style::alpha(style::strong(), 0.07))
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .h_full()
                                .w(gpui::relative(share))
                                .rounded(style::r(3.))
                                .bg(color),
                        ),
                )
        });
        let pressure_line = div()
            .ty(style::ty::CAPTION)
            .text_color(style::faint())
            .child(format!(
                "{} · Chasm uses {}",
                match s.host.pressure {
                    None => "Pressure unknown",
                    Some(_) if pressure => "macOS reports memory pressure",
                    Some(_) => "Pressure normal",
                },
                mem(super::chasm_total(s))
            ));
        let idle = pressure
            .then(|| {
                let (ids, frees) = super::idle_agents(self.model.agents(), s);
                (!ids.is_empty()).then(|| {
                    div()
                        .text_color(style::text2())
                        .child(idle_text(ids.len(), frees, true))
                })
            })
            .flatten();
        let worktrees = by_memory(&self.model, s);
        let more = worktrees.len().saturating_sub(7);
        let th = |text: &'static str, width: f32| {
            div()
                .flex_none()
                .w(style::r(width))
                .flex()
                .justify_end()
                .child(text)
        };
        let rows = worktrees.iter().take(7).map(|(p, w, bytes)| {
            let here = WorktreeRef {
                project: p.id.clone(),
                path: w.path.clone(),
            };
            let jobs: Vec<&Job> = super::in_worktree(s, &here).collect();
            let worst = super::worst(jobs.iter().copied());
            let share = jobs.iter().filter_map(|j| j.cpu).reduce(|a, b| a + b);
            row()
                .min_h(style::r(20.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_baseline()
                        .gap(style::r(5.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(div().flex_none().child(SharedString::from(p.name.clone())))
                        .when(!w.main, |d| {
                            d.child(name(w.label.clone(), true).text_color(style::muted()))
                        }),
                )
                .child(cell(
                    share.map_or_else(String::new, cpu),
                    40.,
                    heat(s, worst, RunawayKind::Cpu {}),
                ))
                .child(cell(
                    mem(*bytes),
                    54.,
                    heat(s, worst, RunawayKind::Memory {}),
                ))
        });
        frame(340.)
            .gap(style::r(10.))
            .text_color(style::muted())
            .child(
                div()
                    .flex()
                    .gap(style::r(8.))
                    .items_baseline()
                    .child(
                        div()
                            .text_color(style::strong())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Resources"),
                    )
                    .child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child("click for processes"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .children(memory)
                    .child(pressure_line),
            )
            .children(idle)
            .when(!worktrees.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            row()
                                .min_h(style::r(18.))
                                .ty(style::ty::MICRO)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(style::faint())
                                .child(div().flex_1().child("WORKTREE"))
                                .child(th("CPU", 40.))
                                .child(th("MEMORY", 54.)),
                        )
                        .children(rows)
                        .when(more > 0, |d| d.child(note(format!("{more} more")))),
                )
            })
    }
}

/// The popover's heading before chasmd's first sample: its close button
/// works already.
pub fn loading_head(on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Div {
    head_row("updated every 2 s while open".to_owned(), on_close)
}

fn head_row(what: String, on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::r(8.))
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(
            div()
                .ty(style::ty::LABEL)
                .text_color(style::text())
                .font_weight(FontWeight::SEMIBOLD)
                .child("Processes"),
        )
        .child(div().flex_1().min_w_0().child(SharedString::from(what)))
        .child(
            div()
                .id("processes-close")
                .flex_none()
                .size(style::r(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .text_color(style::muted())
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
                .tooltip_beside(|_, cx| crate::tabs::tip("Close (esc)", cx))
                .on_click(on_close)
                .child(icon(Icon::X, style::icon::I11)),
        )
}

/// The popover's head and idle line: what Chasm uses, how often it is
/// sampled, and the idle agents to stop.
pub fn popover_head(
    s: &JobsSnapshot,
    scoped: bool,
    idle: (usize, u64),
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_stop_idle: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
) -> [Option<AnyElement>; 2] {
    let gb = |b: u64| (b as f64 / (1024. * 1024. * 1024.)).round();
    let what = if scoped || s.host.memory == 0 {
        "updated every 2 s while open".to_owned()
    } else {
        format!(
            "Chasm uses {} of {} GB · every 2 s while open",
            mem(super::chasm_total(s)),
            gb(s.host.memory)
        )
    };
    let head = head_row(what, on_close).into_any_element();
    let pressure = super::under_pressure(s);
    let idle = (idle.0 > 0).then(|| {
        let text = format!(
            "{}{}",
            if pressure { "Memory is low. " } else { "" },
            idle_text(idle.0, idle.1, false)
        );
        let them = if idle.0 == 1 { "it" } else { "them" };
        let tone = if pressure {
            crate::chat::ui::Tone::Primary
        } else {
            crate::chat::ui::Tone::Secondary
        };
        let enabled = on_stop_idle.is_some();
        div()
            .flex()
            .items_center()
            .gap(style::r(10.))
            .child(
                div()
                    .flex_1()
                    .text_color(if pressure {
                        style::fail()
                    } else {
                        style::text2()
                    })
                    .child(SharedString::from(text)),
            )
            .child(
                crate::chat::ui::button(
                    "stop-idle-agents",
                    format!("Stop {them} · frees {}", mem(idle.1)),
                    tone,
                    enabled,
                )
                .when_some(on_stop_idle, |b, f| b.on_click(f)),
            )
            .into_any_element()
    });
    [Some(head), idle]
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use chasm_protocol::{Host, ProjectId};
    use gpui::TestAppContext;

    use super::*;

    const MB: u64 = 1024 * 1024;

    fn sample(cpu: f32, footprint: u64) -> Rc<JobsSnapshot> {
        let session = crate::sidebar::menu::tests::row(SessionStatus::Idle {}).id;
        Rc::new(JobsSnapshot {
            sampled_at_ms: 0,
            host: Host {
                cpus: 8,
                memory: 16 * 1024 * MB,
                used: None,
                pressure: None,
            },
            jobs: vec![Job {
                owner: JobOwner::Agent { session },
                worktree: Some(worktree()),
                role: JobRole::Runtime {},
                run: None,
                pid: 1,
                start_us: 1,
                pgid: 1,
                command: "claude".into(),
                procs: Vec::new(),
                cpu: Some(cpu),
                cpu5: None,
                footprint,
                growing: false,
                runaway: None,
                dismissed: false,
                ports: Vec::new(),
            }],
            removed: Vec::new(),
        })
    }

    fn worktree() -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: "/a".into(),
        }
    }

    #[gpui::test]
    fn a_table_draws_again_only_when_what_it_shows_changes(cx: &mut TestAppContext) {
        let model = Rc::new(SidebarModel::default());
        let view = cx.new(|cx| TableView::new(cx.entity_id(), cx));
        let notified = Rc::new(Cell::new(0));
        let n = notified.clone();
        cx.update(|cx| cx.observe(&view, move |_, _| n.set(n.get() + 1)).detach());
        let mut set = |s: Rc<JobsSnapshot>, model: &Rc<SidebarModel>, heading| {
            view.update(cx, |t, cx| {
                t.set(&s, model, (&worktree(), heading), None, cx)
            });
            cx.run_until_parked();
            notified.get()
        };
        assert_eq!(set(sample(0.3, 100 * MB), &model, true), 1);
        // The same "<1%" and "100 MB", from other numbers.
        assert_eq!(set(sample(0.4, 100 * MB + MB / 4), &model, true), 1);
        assert_eq!(set(sample(0.4, 120 * MB), &model, true), 2);
        assert_eq!(set(sample(250., 120 * MB), &model, true), 3);
        assert_eq!(set(sample(250., 120 * MB), &model, false), 4);
        // Another index names things anew.
        let other = Rc::new(SidebarModel::default());
        assert_eq!(set(sample(250., 120 * MB), &other, false), 5);
    }
}
