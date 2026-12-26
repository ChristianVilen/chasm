//! Inclusive worktree, owner and job rows for Processes.
use super::*;
use crate::resources;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Worktree(WorktreeRef),
    Loose,
    Unlisted,
    Hidden,
    Outside,
}

impl Group {
    pub fn label(&self, model: &SidebarModel) -> String {
        match self {
            Self::Worktree(w) => model
                .worktree(w)
                .map(|(p, g)| format!("{} / {}", p.name, g.label))
                .unwrap_or_else(|| crate::paths::tilde(&w.path)),
            Self::Loose => "No worktree".into(),
            Self::Unlisted => "Other tracked processes".into(),
            Self::Hidden => "Other profiles".into(),
            Self::Outside => "Outside Chasm · excluded".into(),
        }
    }
}

pub(super) fn hidden(model: &SidebarModel, j: &Job) -> bool {
    j.worktree
        .as_ref()
        .is_some_and(|w| model.hidden.projects.contains(&w.project))
        || matches!(j.owner, JobOwner::Agent { session } if model.hidden.sessions.contains(&session))
}

pub struct Section {
    pub group: Group,
    pub bytes: u64,
    indices: Vec<usize>,
}

impl Section {
    fn jobs<'a>(&self, s: &'a JobsSnapshot) -> Vec<&'a Job> {
        self.indices.iter().map(|&i| &s.jobs[i]).collect()
    }
}

/// Start from the jobs so owners absent from the sidebar are accounted for.
pub fn sections(
    model: &SidebarModel,
    s: &JobsSnapshot,
    scope: Option<&WorktreeRef>,
) -> Vec<Section> {
    let mut groups = Vec::new();
    let mut positions = HashMap::new();
    for (i, j) in s.jobs.iter().enumerate() {
        if scope.is_some() && j.worktree.as_ref() != scope {
            continue;
        }
        let group = if matches!(j.owner, JobOwner::Stray {}) {
            Group::Outside
        } else if hidden(model, j) {
            Group::Hidden
        } else {
            match &j.worktree {
                None => Group::Loose,
                Some(w) if model.worktree(w).is_some() => Group::Worktree(w.clone()),
                Some(_) => Group::Unlisted,
            }
        };
        let index = *positions.entry(group.clone()).or_insert_with(|| {
            groups.push(Section {
                group,
                bytes: 0,
                indices: Vec::new(),
            });
            groups.len() - 1
        });
        let section = &mut groups[index];
        section.bytes += j.footprint;
        section.indices.push(i);
    }
    groups.sort_by_key(|g| (g.group == Group::Outside, std::cmp::Reverse(g.bytes)));
    groups
}

pub(super) fn usage(jobs: &[&Job]) -> (Option<f32>, u64) {
    (
        jobs.iter().map(|j| j.cpu).sum::<Option<f32>>(),
        jobs.iter().map(|j| j.footprint).sum(),
    )
}

pub(super) fn owner_label(model: &SidebarModel, jobs: &[&Job]) -> String {
    let first = jobs[0];
    match first.owner {
        JobOwner::Agent { session } => model
            .agent(session)
            .map(|a| {
                let mut n = sidebar::model::agent_name(Some(a));
                if matches!(a.status, SessionStatus::Idle {}) {
                    n.push_str(" · idle")
                }
                n
            })
            .unwrap_or_else(|| format!("Agent · {}", first.command)),
        JobOwner::Terminal { terminal } => {
            let shell = model
                .shell(terminal)
                .and_then(|t| t.title.as_deref())
                .or_else(|| {
                    jobs.iter()
                        .find(|j| matches!(j.role, JobRole::Shell {}))
                        .map(|j| j.command.as_str())
                });
            shell.map_or_else(|| "Terminal".into(), |n| format!("Terminal · {n}"))
        }
        JobOwner::Stray {} => unreachable!(),
    }
}

pub(super) fn owners<'a>(jobs: &[&'a Job]) -> Vec<Vec<&'a Job>> {
    let mut groups: Vec<Vec<_>> = Vec::new();
    let mut positions = HashMap::new();
    for &j in jobs {
        let i = *positions.entry(&j.owner).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[i].push(j);
    }
    groups.sort_by_key(|g| match g[0].owner {
        JobOwner::Agent { session } => (None, Some(session)),
        JobOwner::Terminal { terminal } => (Some(terminal), None),
        JobOwner::Stray {} => (None, None),
    });
    groups
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Fold {
    Group,
    Owner(JobOwner),
    Job(i32, u64),
}

#[derive(Default)]
struct Folds(HashSet<Fold>);

impl Folds {
    fn expanded(&self, key: &Fold, default: bool) -> bool {
        default ^ self.0.contains(key)
    }
}

struct Tree<'a> {
    shared: HashSet<u16>,
    shown: &'a Shown,
    folds: &'a Folds,
    view: gpui::WeakEntity<TableView>,
    open_port: Option<&'a OpenServerPort>,
}

impl Tree<'_> {
    fn line(
        &self,
        label: String,
        depth: f32,
        fold: Option<(Fold, bool)>,
        jobs: &[&Job],
    ) -> Stateful<Div> {
        let (share, mem) = usage(jobs);
        let s = &self.shown.snapshot;
        let mut line = row()
            .min_h(style::r(28.))
            .pl(style::r(depth * 15.))
            .rounded(style::radius::R4)
            .when(depth == 0., |d| {
                d.font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::text())
            });
        let mut id = format!("job-{}", jobs[0].pid);
        if let Some((key, default)) = &fold {
            id = format!("process-{key:?}");
            let glyph = if self.folds.expanded(key, *default) {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            line = line.child(lead(
                icon(glyph, style::icon::I11).text_color(style::muted()),
            ));
        } else {
            line = line.child(div().flex_none().w(style::r(14.)))
        }
        let mut line = line.id(id).hover(|d| d.bg(style::hover()));
        if let Some((key, _)) = fold {
            let view = self.view.clone();
            line = line.cursor_pointer().on_click(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| {
                    if !v.folds.0.remove(&key) {
                        v.folds.0.insert(key.clone());
                    }
                    v.height.set(None);
                    App::notify(cx, v.parent);
                    cx.notify();
                });
            });
        }
        let first = jobs[0];
        let outside = first.owner == JobOwner::Stray {};
        if depth == 0. && matches!(self.shown.section.group, Group::Worktree(_)) {
            line = line.child(lead(
                icon(Icon::Branch, style::icon::I12).text_color(style::muted()),
            ));
        }
        let owner = depth == 1. && !outside;
        if owner {
            let glyph = if matches!(first.owner, JobOwner::Terminal { .. }) {
                Icon::Terminal
            } else {
                Icon::Agent
            };
            line = line.child(lead(
                icon(glyph, style::icon::I13).text_color(style::muted()),
            ));
        }
        let tip = SharedString::from(label.clone());
        line = line
            .child(name(label, depth > 0. && !owner).flex_1())
            .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx));
        if depth > 0. && !owner {
            let links = match self.open_port {
                Some(open) => PortLinks::Server(open),
                None => PortLinks::Here,
            };
            line = line.children(ports(&self.shared, jobs.iter().copied(), links));
        }
        if depth > 0.
            && let Some(stop) = &self.shown.stop
        {
            if owner
                && let JobOwner::Agent { session } = first.owner
                && let Some(a) = self.shown.model.agent(session)
                && a.disposition.is_none()
                && !a.needs_you
                && a.usage_limit.is_none()
                && resources::stop_blocker(a, Some(s)).is_none()
                && let Some(rt) = jobs.iter().find(|j| j.role == JobRole::Runtime {})
            {
                line = line.child(stop_agent_button(a, rt, stop.agent.clone()));
            } else if !owner && resources::stoppable(first) {
                line = line.child(job_button(first, stop.job.clone()));
            }
        }
        line.children(numbers(
            s,
            resources::worst(jobs.iter().copied()),
            share,
            mem,
        ))
    }

    fn job(&self, j: &Job, label: String, depth: f32) -> Div {
        let key = Fold::Job(j.pid, j.start_us);
        let expanded = self.folds.expanded(&key, false);
        let line = self.line(
            label,
            depth,
            (!j.procs.is_empty()).then_some((key, false)),
            &[j],
        );
        div().child(line).when(expanded, |d| {
            d.children(j.procs.iter().map(|p| {
                row()
                    .pl(style::r(15. * (depth + 1.) + 21.))
                    .child(name(format!("{} · {}", p.name, p.pid), true).flex_1())
                    .child(cell("—".into(), 40., None))
                    .child(cell(resources::memory_text(Some(p.footprint)), 54., None))
            }))
        })
    }

    fn owner(&self, jobs: Vec<&Job>) -> Div {
        let label = owner_label(&self.shown.model, &jobs);
        let key = Fold::Owner(jobs[0].owner.clone());
        let expanded = self.folds.expanded(&key, false);
        let mut d = div().child(self.line(label, 1., Some((key, false)), &jobs));
        if expanded {
            for j in jobs {
                let label = match j.role {
                    JobRole::Runtime {} => "Runtime".into(),
                    JobRole::Shell {} => format!("Shell · {}", j.command),
                    JobRole::Command {} if matches!(j.owner, JobOwner::Terminal { .. }) => {
                        format!("{} · background", j.command)
                    }
                    _ => j.command.clone(),
                };
                d = d.child(self.job(j, label, 2.));
            }
        }
        d
    }

    fn render(&self) -> Div {
        let w = self.shown;
        let model = &w.model;
        let jobs = w.section.jobs(&w.snapshot);
        let g = &w.section.group;
        let outside = *g == Group::Outside;
        let fold = (*g != Group::Hidden).then_some((Fold::Group, !outside));
        let mut d = div().child(self.line(g.label(model), 0., fold, &jobs));
        if *g == Group::Hidden || !self.folds.expanded(&Fold::Group, !outside) {
            return d;
        }
        if outside {
            let mut other = Vec::new();
            for j in jobs {
                if hidden(model, j) {
                    other.push(j);
                    continue;
                }
                let location = j
                    .worktree
                    .as_ref()
                    .map(|wt| {
                        if w.snapshot.removed.iter().any(|r| r.worktree == *wt) {
                            format!("Removed · {}", crate::paths::tilde(&wt.path))
                        } else {
                            Group::Worktree(wt.clone()).label(model)
                        }
                    })
                    .unwrap_or_else(|| "No worktree".into());
                d = d.child(self.job(j, format!("{} · {location}", j.command), 1.));
            }
            if !other.is_empty() {
                let (cpu, mem) = usage(&other);
                d = d.child(
                    kid()
                        .child(name("Other profiles", false).flex_1())
                        .children(numbers(&w.snapshot, None, cpu, mem)),
                );
            }
        } else {
            for group in owners(&jobs) {
                d = d.child(self.owner(group));
            }
        }
        d
    }
}
/// One worktree's table in the popover, as its own view: a sample that
/// changes none of what it shows doesn't draw it again.
pub struct TableView {
    shown: Option<Shown>,
    folds: Folds,
    /// Its height as last drawn, the popover lays it out at: a cached
    /// view is laid out without drawing what's in it.
    height: Rc<Cell<Option<Pixels>>>,
    /// The view the popover is drawn in, told when the height changes.
    parent: EntityId,
    /// Opens a port of the server whose jobs it lists; `None` for this
    /// machine's.
    open_port: Option<OpenServerPort>,
}

struct Shown {
    key: TableKey,
    snapshot: Rc<JobsSnapshot>,
    model: Rc<SidebarModel>,
    section: Section,
    stop: Option<Stops>,
}

/// What a table shows: its numbers as written, not as sampled.
#[derive(PartialEq)]
struct TableKey {
    /// The index it names agents and shells from, by identity.
    model: usize,
    group: Group,
    can_stop: bool,
    jobs: Vec<JobKey>,
    /// Inclusive owner totals and the section total.
    sums: Vec<(String, String)>,
}

#[derive(PartialEq)]
struct JobKey {
    owner: JobOwner,
    worktree: Option<WorktreeRef>,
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
    ports: Vec<(chasm_protocol::Port, bool)>,
}

impl TableKey {
    fn of(s: &JobsSnapshot, model: &Rc<SidebarModel>, section: &Section, can_stop: bool) -> Self {
        let jobs = section.jobs(s);
        let shared = resources::shared_ports(&s.jobs);
        let sum = |jobs: &[&Job]| {
            let (share, mem) = usage(jobs);
            (
                share.map_or_else(String::new, cpu),
                resources::memory_text(Some(mem)),
            )
        };
        let mut sums: Vec<_> = owners(&jobs).iter().map(|g| sum(g)).collect();
        sums.push(sum(&jobs));
        Self {
            model: Rc::as_ptr(model) as usize,
            group: section.group.clone(),
            can_stop,
            jobs: jobs
                .iter()
                .map(|j| JobKey {
                    owner: j.owner.clone(),
                    worktree: j.worktree.clone(),
                    role: j.role,
                    run: j.run,
                    pid: j.pid,
                    start_us: j.start_us,
                    pgid: j.pgid,
                    command: j.command.clone(),
                    cpu: j.cpu.map_or_else(String::new, cpu),
                    mem: resources::memory_text(Some(j.footprint)),
                    heat: j.runaway.as_ref().map(|r| (r.kind, resources::red(s, j))),
                    procs: (j.procs.iter())
                        .map(|p| {
                            (
                                p.pid,
                                p.name.clone(),
                                resources::memory_text(Some(p.footprint)),
                            )
                        })
                        .collect(),
                    ports: j
                        .ports
                        .iter()
                        .map(|p| (p.clone(), shared.contains(&p.port)))
                        .collect(),
                })
                .collect(),
            sums,
        }
    }
}

impl TableView {
    /// A table whose spinners a [`crate::icons::Spinners`] with its
    /// entity as a scope draws, so that they turn without drawing it.
    pub fn new(
        parent: EntityId,
        open_port: Option<OpenServerPort>,
        cx: &mut Context<Self>,
    ) -> Self {
        let scope = cx.entity_id();
        cx.on_release(move |_, cx| crate::icons::forget_spin_scope(scope, cx))
            .detach();
        crate::style::observe_theme_colors(cx).detach();
        Self {
            shown: None,
            folds: Folds::default(),
            height: Rc::new(Cell::new(None)),
            parent,
            open_port,
        }
    }

    /// Its height as last drawn; `None` until it is.
    pub fn height(&self) -> Option<Pixels> {
        self.height.get()
    }

    pub fn set(
        &mut self,
        s: &Rc<JobsSnapshot>,
        model: &Rc<SidebarModel>,
        section: Section,
        stop: Option<Stops>,
        cx: &mut Context<Self>,
    ) {
        let key = TableKey::of(s, model, &section, stop.is_some());
        let changed = self.shown.as_ref().is_none_or(|w| w.key != key);
        self.shown = Some(Shown {
            key,
            snapshot: s.clone(),
            model: model.clone(),
            section,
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
        let tree = Tree {
            shared: resources::shared_ports(&w.snapshot.jobs),
            shown: w,
            folds: &self.folds,
            view: cx.entity().downgrade(),
            open_port: self.open_port.as_ref(),
        };
        let (height, parent) = (self.height.clone(), self.parent);
        let content = div()
            .relative()
            .w_full()
            .flex_none()
            .pt(style::r(3.))
            .border_t_1()
            .border_color(style::border())
            .child(tree.render())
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
            daemon_footprint: None,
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

    #[test]
    fn totals_reconcile_across_owners_worktrees_and_profiles() {
        use crate::sidebar::model::tests::{project, worktree as placed};
        let model = SidebarModel::build_placed(&[
            project("p", "atlas", "/a"),
            placed("p", "/a", Some("main"), true),
        ]);
        let mut s = (*sample(2., 192 * MB)).clone();
        s.daemon_footprint = Some(68 * MB);
        let agent = s.jobs[0].owner.clone();
        let term = JobOwner::Terminal {
            terminal: "01JEB6Q8Z3M4N5P6Q7R8S9T004".parse().unwrap(),
        };
        let mut add = |owner, role, mb: u64, worktree| {
            s.jobs.push(Job {
                owner,
                role,
                footprint: mb * MB,
                worktree,
                pid: s.jobs.len() as i32 + 1,
                ..s.jobs[0].clone()
            });
        };
        add(agent.clone(), JobRole::Command {}, 256, Some(worktree()));
        add(term.clone(), JobRole::Shell {}, 12, Some(worktree()));
        add(term.clone(), JobRole::Foreground {}, 148, Some(worktree()));
        add(term, JobRole::Command {}, 32, Some(worktree()));
        let mut unlisted = worktree();
        unlisted.path = "/b".into();
        add(JobOwner::Stray {}, JobRole::Stray {}, 600, Some(worktree()));
        add(
            JobOwner::Stray {},
            JobRole::Stray {},
            100,
            Some(unlisted.clone()),
        );
        let mut loose = s.jobs[0].clone();
        loose.worktree = None;
        loose.footprint = 64 * MB;
        loose.owner = JobOwner::Agent {
            session: "01JEB6Q8Z3M4N5P6Q7R8S9T002".parse().unwrap(),
        };
        s.jobs.push(loose);
        s.jobs.push(Job {
            owner: JobOwner::Agent {
                session: "01JEB6Q8Z3M4N5P6Q7R8S9T003".parse().unwrap(),
            },
            worktree: Some(unlisted),
            footprint: 320 * MB,
            ..s.jobs[0].clone()
        });
        let all = sections(&model, &s, None);
        assert_eq!(
            all.iter().map(|g| g.bytes / MB).collect::<Vec<_>>(),
            [640, 320, 64, 700]
        );
        assert_eq!(all[1].group, Group::Unlisted);
        assert_eq!(all[2].group, Group::Loose);
        assert_eq!(all[3].group, Group::Outside);
        let local = sections(&model, &s, Some(&worktree()));
        assert_eq!(local.len(), 2);
        assert_eq!(local[1].bytes, 600 * MB);
        let by_owner = owners(&local[0].jobs(&s));
        assert_eq!(usage(&by_owner[0]), (Some(4.), 448 * MB));
        assert_eq!(usage(&by_owner[1]), (Some(6.), 192 * MB));
        let m = resources::Memory::of(&s, Some(221 * MB)).summary();
        assert_eq!(m.overhead, "289 MB");
        assert_eq!(m.work, "1.0 GB");
        assert_eq!(m.total, "1.3 GB");
        assert_eq!(
            resources::Memory::of(&s, Some(221 * MB))
                .status(crate::hosts::HostId::Local, None)
                .total,
            m.total
        );
        let mut other = model;
        other.hidden.projects.insert(worktree().project);
        assert_eq!(sections(&other, &s, None)[0].group, Group::Hidden);
    }

    #[gpui::test]
    fn a_table_draws_again_only_when_what_it_shows_changes(cx: &mut TestAppContext) {
        let model = Rc::new(SidebarModel::default());
        let view = cx.new(|cx| TableView::new(cx.entity_id(), None, cx));
        let notified = Rc::new(Cell::new(0));
        let n = notified.clone();
        cx.update(|cx| cx.observe(&view, move |_, _| n.set(n.get() + 1)).detach());
        let mut set = |s: Rc<JobsSnapshot>, model: &Rc<SidebarModel>, heading: bool| {
            view.update(cx, |t, cx| {
                let mut section = sections(model, &s, None).remove(0);
                if !heading {
                    section.group = Group::Loose;
                }
                t.set(&s, model, section, None, cx)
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
