//! How the jobs draw: the runaway chip, a worktree's table of processes
//! (its hover card, and each worktree in the Processes popover), the
//! status bar's resources tooltip and the popover.

use std::rc::Rc;

use chasm_model::{RunSeq, SessionId, TerminalId};
use chasm_protocol::{
    Job, JobOwner, JobRole, JobsSnapshot, RunawayKind, SessionStatus, WorktreeRef,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontWeight, IntoElement, ParentElement, Render,
    Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, prelude::*,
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
        .tooltip(move |_, cx| crate::tabs::tip(tip.clone(), cx))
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

fn tag(text: &'static str, color: Rgba) -> Div {
    div()
        .flex_none()
        .ty(style::ty::MICRO)
        .text_color(color)
        .child(text)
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

fn note(text: impl Into<SharedString>) -> Div {
    div()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(text.into())
}

/// What stops an agent's process from the table, where it can be.
pub type StopAgent = Rc<dyn Fn(SessionId, Option<RunSeq>, &mut Window, &mut App)>;

/// What a worktree's table draws from.
pub struct Table<'a> {
    pub snapshot: &'a JobsSnapshot,
    pub project: &'a ProjectGroup,
    pub group: &'a WorktreeGroup,
    pub model: &'a SidebarModel,
    /// Stop on each agent that could be stopped now, in the popover.
    pub stop: Option<StopAgent>,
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
            .text_ellipsis()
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
                        r = r.child(stop_button(a, rt, stop.clone()));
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
                    .children(numbers(s, Some(j), j.cpu, j.footprint))
                    .into_any_element(),
            );
        }
        for j in jobs.iter().filter(|j| j.owner == JobOwner::Stray {}) {
            rows.push(
                row()
                    .child(lead(
                        icon(Icon::Process, style::icon::I12).text_color(style::muted()),
                    ))
                    .child(name(j.command.clone(), true))
                    .child(tag("outside Chasm", style::faint()))
                    .child(div().flex_1())
                    .children(numbers(s, Some(j), j.cpu, j.footprint))
                    .into_any_element(),
            );
        }
        (rows, jobs, off)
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
fn stop_button(a: &AgentRow, rt: &Job, stop: StopAgent) -> Stateful<Div> {
    let (id, run) = (a.id, rt.run);
    let tip = SharedString::from(format!(
        "Stop the agent's process · frees {}",
        mem(rt.footprint)
    ));
    div()
        .id(SharedString::from(format!("stop-agent-{id}")))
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
        .tooltip(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            stop(id, run, window, cx)
        })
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

/// A worktree's hover card: its table and what the numbers mean.
pub fn card(table: &Table) -> Div {
    frame(CARD_WIDTH)
        .child(table.render(false))
        .child(note(CPU_NOTE))
        .child(note(
            "Choose Processes… in the worktree's menu to stop an idle agent.",
        ))
}

/// The worktrees the jobs are in, by `model`'s projects, with what they
/// use; most first.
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
    out.sort_by(|a, b| b.2.cmp(&a.2));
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
                .tooltip(|_, cx| crate::tabs::tip("Close (esc)", cx))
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
