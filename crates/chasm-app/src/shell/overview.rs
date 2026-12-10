//! A project's overview page, which the main area shows for a project in
//! place of a tab: a line per worktree, grouped by what it wants of the
//! user, then the project's latest past sessions.
//!
//! The sidebar lists a project's sessions; the page says what state each
//! branch is in. A worktree's line names its most pressing agent or shell,
//! else its last past session, beside its pull request, its diff and when
//! it was last worked in. [`Layout`] decides the lines and their order
//! from the model alone; the page draws them and acts on them by their
//! place in it.

use std::cmp::Reverse;

use chasm_protocol::{
    Checks, FetchBody, FetchReq, HistoryFilter, HistoryHit, HistoryScope, PrState, SessionStatus,
};
use gpui::{FontWeight, KeyDownEvent, MouseButton, Rgba, Stateful};

use super::*;
use crate::sidebar::model::{AgentRow, ProjectGroup, ShellRow, WorktreeGroup};

/// The past sessions asked for: enough that each worktree's last is
/// likely among them.
const FETCHED: u32 = 50;
/// The past sessions listed under the worktrees.
const RECENT: usize = 6;
/// As [`RECENT`], for a project whose worktree lines already name live
/// work.
const RECENT_BUSY: usize = 3;

/// A project's overview page, while the main area shows it.
pub(super) struct Overview {
    pub project: ProjectId,
    /// The project's latest past sessions, newest first, once chasmd lists
    /// them.
    recent: Vec<HistoryHit>,
    /// The worktrees with nothing on them are listed, not folded.
    show_quiet: bool,
    /// The line the keyboard is on, by its place among the page's lines.
    selected: Option<usize>,
    focus: FocusHandle,
}

impl Overview {
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// What the pane draws of it, as of the sidebar's `rev`.
    pub fn stamp(&self, rev: u64) -> OverviewStamp {
        (
            self.project.clone(),
            self.recent.len(),
            rev,
            self.show_quiet,
            self.selected,
        )
    }
}

/// See [`Overview::stamp`].
pub(super) type OverviewStamp = (ProjectId, usize, u64, bool, Option<usize>);

/// Where a worktree's line goes, most pressing first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Bucket {
    NeedsYou,
    InProgress,
    /// No live work, but a pull request, a diff or a snoozed agent, or
    /// the main worktree.
    Open,
    /// Its pull request is merged or closed and nothing runs in it.
    Done,
    /// Nothing on it at all.
    Quiet,
}

impl Bucket {
    fn title(self) -> &'static str {
        match self {
            Bucket::NeedsYou => "Needs you",
            Bucket::InProgress => "In progress",
            Bucket::Open => "Open",
            Bucket::Done => "Merged or closed",
            Bucket::Quiet => "Nothing on them",
        }
    }
}

/// The bucket of a worktree with an agent that `needs` the user, with
/// `live` agents or shells, with a pull request in `pr`, and `dirty`
/// with a diff or a snoozed agent.
fn bucket(needs: bool, live: bool, main: bool, pr: Option<PrState>, dirty: bool) -> Bucket {
    match pr {
        _ if needs => Bucket::NeedsYou,
        _ if live => Bucket::InProgress,
        Some(PrState::Merged | PrState::Closed) => Bucket::Done,
        Some(_) => Bucket::Open,
        None if dirty || main => Bucket::Open,
        None => Bucket::Quiet,
    }
}

/// The innermost of `roots` that `cwd` is in.
fn innermost<'a>(roots: impl Iterator<Item = &'a str>, cwd: &str) -> Option<&'a str> {
    roots
        .filter(|root| {
            let root = root.trim_end_matches('/');
            cwd.strip_prefix(root)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        .max_by_key(|root| root.len())
}

/// Whether the agent is one the sidebar lists outside Snoozed and Settled.
fn live(a: &AgentRow) -> bool {
    !a.settled() && !a.snoozed()
}

/// What a line says its worktree is about.
enum About<'a> {
    /// Its most pressing live agent, else a snoozed one.
    Agent(&'a AgentRow),
    Shell(&'a ShellRow),
    /// The last past session that ran in it.
    Past(&'a HistoryHit),
    Nothing,
}

/// A worktree's line, or that of an agent or shell outside every listed
/// worktree.
struct Row<'a> {
    bucket: Bucket,
    /// `None` outside every listed worktree.
    worktree: Option<&'a WorktreeGroup>,
    label: String,
    /// The branch it rebases onto, unless that is the main worktree's.
    base: Option<&'a str>,
    about: About<'a>,
    /// Its live agents and shells besides the one [`About`] names.
    more: usize,
    last_ms: Option<i64>,
}

/// What activating a line does.
enum Act {
    Agent(SessionId),
    Shell(TerminalId),
    Worktree(WorktreeRef),
    Past(Box<HistoryHit>),
    /// Lists or folds the worktrees with nothing on them.
    Fold,
}

/// A line as the keyboard and a click see it.
struct Entry {
    act: Act,
    /// The worktree a new agent or shell asked for on the line goes in.
    worktree: Option<WorktreeRef>,
}

/// The page's lines, in the order it draws them: the worktrees with
/// something on them by bucket, the fold of those with nothing, those if
/// unfolded, then past sessions.
struct Layout<'a> {
    project: &'a ProjectGroup,
    /// By bucket, then latest first.
    rows: Vec<Row<'a>>,
    /// How many of `rows` come before the quiet ones.
    loud: usize,
    show_quiet: bool,
    recent: Vec<&'a HistoryHit>,
}

impl<'a> Layout<'a> {
    fn new(project: &'a ProjectGroup, hits: &'a [HistoryHit], show_quiet: bool) -> Self {
        let main_branch = (project.worktrees.iter())
            .find(|w| w.main)
            .map(|w| w.label.as_str());
        let home = |hit: &HistoryHit| {
            let cwd = hit.cwd.as_deref()?;
            innermost(project.worktrees.iter().map(|w| w.path.as_str()), cwd)
        };
        let mut rows: Vec<Row<'a>> = (project.worktrees.iter())
            .map(|w| {
                let past = hits.iter().find(|h| home(h) == Some(w.path.as_str()));
                Row::of_worktree(w, main_branch, past)
            })
            .chain(project.loose.iter().filter(|a| live(a)).map(Row::of_agent))
            .chain(project.loose_shells.iter().map(Row::of_shell))
            .collect();
        rows.sort_by(|a, b| {
            let key = |r: &Row| (r.bucket, Reverse(r.last_ms.unwrap_or(0)));
            key(a).cmp(&key(b)).then_with(|| a.label.cmp(&b.label))
        });
        let loud = rows.iter().filter(|r| r.bucket != Bucket::Quiet).count();
        let busy = rows.iter().any(|r| r.bucket <= Bucket::InProgress);
        let recent = (hits.iter())
            .take(if busy { RECENT_BUSY } else { RECENT })
            .collect();
        Self {
            project,
            rows,
            loud,
            show_quiet,
            recent,
        }
    }

    fn quiet(&self) -> usize {
        self.rows.len() - self.loud
    }

    /// The worktree lines drawn, each with its place among the lines.
    fn shown(&self) -> impl Iterator<Item = (usize, &Row<'a>)> {
        let fold = usize::from(self.quiet() > 0);
        let quiet = if self.show_quiet { self.quiet() } else { 0 };
        (self.rows[..self.loud].iter().enumerate()).chain(
            (self.rows[self.loud..self.loud + quiet].iter().enumerate())
                .map(move |(n, row)| (self.loud + fold + n, row)),
        )
    }

    /// The fold's place among the lines, if any worktree has nothing on
    /// it.
    fn fold(&self) -> Option<usize> {
        (self.quiet() > 0).then_some(self.loud)
    }

    /// The first past session's place among the lines.
    fn recent_from(&self) -> usize {
        let quiet = match self.quiet() {
            0 => 0,
            n if self.show_quiet => 1 + n,
            _ => 1,
        };
        self.loud + quiet
    }

    /// The branch of the worktree `hit` ran in.
    fn branch(&self, hit: &HistoryHit) -> Option<&'a str> {
        let cwd = hit.cwd.as_deref()?;
        let path = innermost(self.project.worktrees.iter().map(|w| w.path.as_str()), cwd)?;
        let worktree = self.project.worktrees.iter().find(|w| w.path == path)?;
        Some(worktree.label.as_str())
    }

    /// Every line, in order.
    fn entries(&self) -> Vec<Entry> {
        let of = |row: &Row| {
            let worktree = row.worktree.map(|w| WorktreeRef {
                project: self.project.id.clone(),
                path: w.path.clone(),
            });
            let act = match (&row.about, &worktree) {
                (About::Agent(a), _) => Act::Agent(a.id),
                (About::Shell(s), _) => Act::Shell(s.id),
                (_, Some(worktree)) => Act::Worktree(worktree.clone()),
                // Only an agent or a shell is outside every worktree.
                (_, None) => Act::Fold,
            };
            Entry { act, worktree }
        };
        let quiet = if self.show_quiet { self.quiet() } else { 0 };
        (self.rows[..self.loud].iter().map(of))
            .chain(self.fold().map(|_| Entry {
                act: Act::Fold,
                worktree: None,
            }))
            .chain(self.rows[self.loud..self.loud + quiet].iter().map(of))
            .chain(self.recent.iter().map(|hit| Entry {
                act: Act::Past(Box::new((*hit).clone())),
                worktree: None,
            }))
            .collect()
    }
}

impl<'a> Row<'a> {
    fn of_worktree(
        w: &'a WorktreeGroup,
        main_branch: Option<&str>,
        past: Option<&'a HistoryHit>,
    ) -> Self {
        // The one that needs the user, else one working, else the latest.
        let pressing = (w.agents.iter().filter(|a| live(a))).min_by_key(|a| {
            (
                !a.needs_you,
                a.status != SessionStatus::Working {},
                Reverse(a.last_activity_ms),
            )
        });
        let agents = w.agents.iter().filter(|a| live(a)).count();
        let snoozed = w.agents.iter().find(|a| a.snoozed());
        let about = match (pressing, w.shells.first(), snoozed, past) {
            (Some(a), ..) => About::Agent(a),
            (None, Some(s), ..) => About::Shell(s),
            (None, None, Some(a), _) => About::Agent(a),
            (None, None, None, Some(hit)) => About::Past(hit),
            (None, None, None, None) => About::Nothing,
        };
        let last_ms = match &about {
            About::Agent(a) => Some(a.last_activity_ms.max(a.created_ms)),
            About::Shell(s) => Some(s.created_ms),
            About::Past(hit) => Some(hit.last_ms),
            About::Nothing => None,
        };
        let work = agents + w.shells.len();
        Self {
            bucket: bucket(
                w.agents.iter().any(|a| live(a) && a.needs_you),
                work > 0,
                w.main,
                w.pr.as_ref().map(|pr| pr.state),
                // A snoozed agent is work held open, as a diff is.
                w.diff.is_some_and(|d| d.files > 0) || snoozed.is_some(),
            ),
            worktree: Some(w),
            label: w.label.clone(),
            base: w.base.as_deref().filter(|b| Some(*b) != main_branch),
            about,
            more: work.saturating_sub(1),
            last_ms,
        }
    }

    fn of_agent(a: &'a AgentRow) -> Self {
        Self {
            bucket: bucket(a.needs_you, true, false, None, false),
            worktree: None,
            label: crate::paths::tilde(&a.cwd),
            base: None,
            about: About::Agent(a),
            more: 0,
            last_ms: Some(a.last_activity_ms.max(a.created_ms)),
        }
    }

    fn of_shell(s: &'a ShellRow) -> Self {
        Self {
            bucket: Bucket::InProgress,
            worktree: None,
            label: crate::paths::tilde(&s.worktree.path),
            base: None,
            about: About::Shell(s),
            more: 0,
            last_ms: Some(s.created_ms),
        }
    }
}

/// An agent's state in a word, and its colour.
fn agent_state(a: &AgentRow) -> (&'static str, Rgba) {
    match () {
        _ if a.snoozed() => ("snoozed", style::faint()),
        _ if a.needs_you => ("needs you", style::wait()),
        _ if a.status == (SessionStatus::Working {}) => ("working", style::run()),
        _ if a.unseen && a.completed => ("finished", style::text()),
        _ => ("idle", style::faint()),
    }
}

impl Shell {
    /// Shows `project`'s overview page in the main area.
    pub(super) fn open_overview(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal_open() || !self.model.projects.iter().any(|p| p.id == project) {
            return;
        }
        self.traversal = None;
        self.commit_rename(cx);
        self.close_history(cx);
        let group = self.model.projects.iter().find(|p| p.id == project);
        // Its worktrees' sessions; a folder project's folder holds only
        // its own.
        let roots: Vec<String> = (group.into_iter())
            .flat_map(|p| p.worktrees.iter().map(|w| w.path.clone()))
            .collect();
        let exact = match group {
            Some(p) if p.kind.is_folder() => roots.clone(),
            _ => Vec::new(),
        };
        let what = FetchReq::BrowseHistory {
            query: String::new(),
            filter: HistoryFilter {
                scope: Some(HistoryScope {
                    include: roots,
                    exact,
                    ..HistoryScope::default()
                }),
                profile: self.profile.clone(),
                ..HistoryFilter::default()
            },
            after: None,
            limit: FETCHED,
        };
        let this = cx.weak_entity();
        let asked = project.clone();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, this, move |this: &mut Self, _, body, cx| {
                if let (Some(open), Ok(FetchBody::BrowseHistory { hits, .. })) =
                    (&mut this.overview, body)
                    && open.project == asked
                {
                    open.recent = hits;
                    cx.notify();
                }
            })
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.overview = Some(Overview {
            project,
            recent: Vec::new(),
            show_quiet: false,
            selected: None,
            focus,
        });
        self.refresh_status(cx);
        cx.notify();
    }

    /// The open overview's lines, in order.
    fn overview_entries(&self) -> Vec<Entry> {
        let Some(open) = &self.overview else {
            return Vec::new();
        };
        (self.model.projects.iter())
            .find(|p| p.id == open.project)
            .map_or_else(Vec::new, |group| {
                Layout::new(group, &open.recent, open.show_quiet).entries()
            })
    }

    /// Does what the overview's line `n` is for.
    fn overview_activate(&mut self, n: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.overview_entries().into_iter().nth(n) else {
            return;
        };
        match entry.act {
            Act::Fold => {
                if let Some(open) = &mut self.overview {
                    open.show_quiet = !open.show_quiet;
                    open.selected = open.selected.map(|_| n);
                }
                cx.notify();
            }
            Act::Agent(id) => {
                self.close_history(cx);
                self.show(Selection::Agent(id), cx)
            }
            Act::Shell(id) => {
                self.close_history(cx);
                self.show(Selection::Terminal(id), cx)
            }
            Act::Worktree(worktree) => {
                self.close_history(cx);
                self.select_worktree(worktree, cx)
            }
            Act::Past(hit) => {
                self.close_history(cx);
                self.continue_hit(&hit, cx)
            }
        }
    }

    /// What Resume would show of `project`, named, if it is an agent or a
    /// shell.
    fn overview_resume(&self, project: &ProjectId, cx: &App) -> Option<String> {
        let view = match self.hub.read(cx).view(&self.workspace) {
            Some((View::Workspace(view), _)) => Some(view),
            _ => None,
        };
        match visits::resume(project, self.visits.get(project), &self.model, view) {
            Some(Resume::Show(Selection::Agent(a))) => {
                Some(sidebar::model::agent_name(self.model.agent(a)))
            }
            Some(Resume::Show(Selection::Terminal(t))) => {
                Some(self.model.shell(t).map_or("shell", |s| s.name()).to_owned())
            }
            _ => None,
        }
    }

    /// The overview's main action: back to where the project was left,
    /// else a new agent in its main worktree.
    fn overview_primary(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if self.overview_resume(&project, cx).is_some() {
            self.close_history(cx);
            return self.switch_project(project, cx);
        }
        if let Some(worktree) = self.main_worktree(&project) {
            self.close_history(cx);
            self.place_agent(worktree, cx);
        }
    }

    /// A key pressed on the overview; whether it was one of its own.
    fn overview_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(open) = &self.overview else {
            return false;
        };
        let (project, selected) = (open.project.clone(), open.selected);
        let entries = self.overview_entries();
        // The selected line's worktree, else the main one.
        let target = |this: &Self| {
            (selected.and_then(|n| entries.get(n)))
                .and_then(|e| e.worktree.clone())
                .or_else(|| this.main_worktree(&project))
        };
        match key {
            "escape" => self.close_history(cx),
            "enter" => match selected {
                Some(n) => self.overview_activate(n, cx),
                None => self.overview_primary(project, cx),
            },
            "down" | "j" | "up" | "k" if !entries.is_empty() => {
                let last = entries.len() - 1;
                let next = match (selected, matches!(key, "down" | "j")) {
                    (None, true) => 0,
                    (None, false) => last,
                    (Some(n), true) => (n + 1).min(last),
                    (Some(n), false) => n.saturating_sub(1),
                };
                if let Some(open) = &mut self.overview {
                    open.selected = Some(next);
                }
                cx.notify();
            }
            "n" => {
                if let Some(worktree) = target(self) {
                    self.close_history(cx);
                    self.place_agent(worktree, cx);
                }
            }
            "s" => {
                if let Some(worktree) = target(self) {
                    self.close_history(cx);
                    self.new_shell(worktree, cx);
                }
            }
            "e" => {
                if let Some(worktree) = target(self) {
                    self.open_worktree(&worktree.path, crate::sidebar::menu::OpenIn::Editor, cx);
                }
            }
            _ => return false,
        }
        true
    }

    /// The overview page of the project it is open for.
    pub(super) fn overview_page(&self, open: &Overview, cx: &mut Context<Self>) -> Stateful<Div> {
        let cx: &Context<Self> = cx;
        let Some(group) = self.model.projects.iter().find(|p| p.id == open.project) else {
            return div()
                .id("project-overview")
                .flex_1()
                .child(placeholder("That project is gone."));
        };
        let now = sidebar::now_ms();
        let layout = Layout::new(group, &open.recent, open.show_quiet);
        let removable = layout.rows.iter().any(|r| r.bucket == Bucket::Done);

        let mut lines: Vec<AnyElement> = Vec::new();
        let mut bucket = None;
        for (n, row) in layout.shown() {
            if bucket != Some(row.bucket) && row.bucket != Bucket::Quiet {
                bucket = Some(row.bucket);
                lines.push(heading(row.bucket.title(), !lines.is_empty()).into_any_element());
            }
            let selected = open.selected == Some(n);
            lines.push(
                self.overview_row(row, n, selected, removable, now, cx)
                    .into_any_element(),
            );
            // The fold follows the last line with something on it.
            if n + 1 == layout.loud
                && let Some(at) = layout.fold()
            {
                lines.push(self.overview_fold(&layout, at, open, cx).into_any_element());
            }
        }
        if layout.loud == 0
            && let Some(at) = layout.fold()
        {
            lines.insert(
                0,
                self.overview_fold(&layout, at, open, cx).into_any_element(),
            );
        }

        let from = layout.recent_from();
        let recent = (!layout.recent.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .child(heading("Recent sessions", false))
                .children(layout.recent.iter().enumerate().map(|(i, hit)| {
                    let n = from + i;
                    let title = match hit.title.trim() {
                        "" => sidebar::model::UNTITLED.to_owned(),
                        t => t.lines().next().unwrap_or_default().to_owned(),
                    };
                    let branch = layout.branch(hit).unwrap_or_default().to_owned();
                    line(format!("overview-recent-{i}"), open.selected == Some(n))
                        .child(cell(14.))
                        .child(text(title, style::text2()).flex_1())
                        .child(
                            cell(190.)
                                .child(text(branch, style::faint()).ty(style::ty::CAPTION.mono())),
                        )
                        .child(
                            cell(64.)
                                .child(note(crate::search::harness_name(hit.harness).to_owned())),
                        )
                        .child(
                            cell(44.)
                                .justify_end()
                                .child(note(sidebar::ago(hit.last_ms, now))),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.overview_activate(n, cx)
                        }))
                }))
        });

        div()
            .id("project-overview")
            .track_focus(&open.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let keystroke = &event.keystroke;
                if !keystroke.modifiers.modified() && this.overview_key(&keystroke.key, cx) {
                    cx.stop_propagation();
                }
            }))
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_w(style::r(900.))
                    .px(style::r(32.))
                    .pt(px(titlebar::ROW_HEIGHT + 8.))
                    .pb(style::r(32.))
                    .flex()
                    .flex_col()
                    .gap(style::r(18.))
                    .child(self.overview_head(group))
                    .child(self.overview_actions(group, removable, cx))
                    .child(div().flex().flex_col().children(lines))
                    .children(recent)
                    .child(
                        div()
                            .pl(style::r(8.))
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child("↑ ↓ choose  ·  ↵ open  ·  n agent  ·  s shell  ·  e editor  ·  esc close"),
                    ),
            )
            // With no tab strip, the top row is the title bar.
            .child(
                self.drag
                    .area("overview-title-space")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(titlebar::ROW_HEIGHT)),
            )
    }

    /// The page's name and path, and under them what of the project
    /// wants a look.
    fn overview_head(&self, group: &ProjectGroup) -> Div {
        let agents = || {
            (group.worktrees.iter())
                .flat_map(|w| &w.agents)
                .chain(&group.loose)
        };
        let working = agents().filter(|a| live(a)).count();
        let needs = agents().filter(|a| live(a) && a.needs_you).count();
        let snoozed = agents().filter(|a| a.snoozed()).count();
        let shells = (group.worktrees.iter().map(|w| w.shells.len())).sum::<usize>()
            + group.loose_shells.len();
        let prs = || group.worktrees.iter().filter_map(|w| w.pr.as_ref());
        let open = prs()
            .filter(|pr| matches!(pr.state, PrState::Open | PrState::Draft))
            .count();
        let failing = prs()
            .filter(|pr| {
                matches!(pr.state, PrState::Open | PrState::Draft)
                    && pr.checks == Some(Checks::Failing)
            })
            .count();
        let count = |n: usize, one: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {one}s"),
        };
        let mut facts: Vec<(String, Rgba)> = Vec::new();
        if working + shells == 0 {
            facts.push(("no sessions".into(), style::muted()));
        }
        if working > 0 {
            facts.push((count(working, "agent"), style::muted()));
        }
        if needs > 0 {
            facts.push((crate::sidebar::needs_text(needs), style::wait()));
        }
        if shells > 0 {
            facts.push((count(shells, "shell"), style::muted()));
        }
        if snoozed > 0 {
            facts.push((format!("{snoozed} snoozed"), style::faint()));
        }
        if open > 0 {
            facts.push((count(open, "open PR"), style::muted()));
        }
        if failing > 0 {
            let checks = if failing == 1 { "check" } else { "checks" };
            facts.push((format!("{failing} failing {checks}"), style::fail()));
        }
        div()
            .flex()
            .flex_col()
            .gap(style::r(4.))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(style::r(12.))
                    .child(
                        div()
                            .ty(style::ty::TITLE)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style::strong())
                            .child(SharedString::from(group.name.clone())),
                    )
                    .child(
                        text(crate::paths::tilde(&group.root), style::faint())
                            .ml_auto()
                            .ty(style::ty::CAPTION.mono()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(style::r(14.))
                    .ty(style::ty::LABEL)
                    .children(facts.into_iter().map(|(fact, color)| {
                        div().text_color(color).child(SharedString::from(fact))
                    })),
            )
    }

    /// The page's actions: the main one filled, the rest quiet.
    fn overview_actions(&self, group: &ProjectGroup, removable: bool, cx: &Context<Self>) -> Div {
        let can_act = self.hub.read(cx).state().can_act();
        let id = &group.id;
        let resume = self.overview_resume(id, cx);
        let label = match &resume {
            Some(what) => format!("Resume: {} ↵", clip(what, 32)),
            None => "New agent ↵".to_owned(),
        };
        let (p1, p2, p3, p4) = (id.clone(), id.clone(), id.clone(), id.clone());
        let root = group.root.clone();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(style::r(4.))
            .child(
                div()
                    .id("overview-primary")
                    .flex_none()
                    .mr(style::r(6.))
                    .px(style::r(12.))
                    .py(style::r(4.))
                    .rounded(style::radius::R6)
                    .bg(style::accent())
                    .ty(style::ty::LABEL)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::on_accent())
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .when(!can_act, |b| b.opacity(0.5))
                    .child(SharedString::from(label))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.overview_primary(p1.clone(), cx)
                    })),
            )
            .children(resume.is_some().then(|| {
                quiet("overview-agent", "New agent").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if let Some(worktree) = this.main_worktree(&p2) {
                            this.close_history(cx);
                            this.place_agent(worktree, cx);
                        }
                    },
                ))
            }))
            .child(quiet("overview-shell", "New shell").on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    if let Some(worktree) = this.main_worktree(&p3) {
                        this.close_history(cx);
                        this.new_shell(worktree, cx);
                    }
                },
            )))
            .children(group.kind.is_git().then(|| {
                quiet("overview-worktree", "New worktree…").on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.new_worktree(window, cx)),
                )
            }))
            .children(removable.then(|| {
                quiet("overview-cleanup", "Clean up…").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.pending_sheet = Some(PendingSheet::Cleanup(Some(p4.clone())));
                        cx.notify();
                    },
                ))
            }))
            .child(
                quiet("overview-editor", "Open in editor").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.open_worktree(&root, crate::sidebar::menu::OpenIn::Editor, cx)
                    },
                )),
            )
            .child(quiet("overview-history", "History").on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| {
                    this.close_history(cx);
                    this.open_history(window, cx)
                },
            )))
    }

    /// The line that lists or folds the worktrees with nothing on them.
    fn overview_fold(
        &self,
        layout: &Layout,
        at: usize,
        open: &Overview,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let glyph = if open.show_quiet {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let what = match layout.quiet() {
            1 => "1 worktree with nothing on it".to_owned(),
            n => format!("{n} worktrees with nothing on them"),
        };
        line("overview-fold".into(), open.selected == Some(at))
            .mt(style::r(6.))
            .child(cell(14.).child(icon(glyph, style::icon::I10).text_color(style::faint())))
            .child(text(what, style::muted()).ty(style::ty::LABEL))
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.overview_activate(at, cx)),
            )
    }

    /// A worktree's line: its branch, what it is about, its pull request,
    /// its diff and when it was last worked in. `removable` keeps room
    /// for the Remove of a merged or closed one.
    fn overview_row(
        &self,
        row: &Row,
        n: usize,
        selected: bool,
        removable: bool,
        now: i64,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let quiet = row.bucket >= Bucket::Done;
        let mark = match &row.about {
            About::Agent(a) if !a.snoozed() => div()
                .size(style::r(7.))
                .rounded_full()
                .bg(agent_state(a).1)
                .into_any_element(),
            About::Shell(_) => icon(Icon::Terminal, style::icon::I12)
                .text_color(style::muted())
                .into_any_element(),
            _ => icon(Icon::Branch, style::icon::I12)
                .text_color(style::faint())
                .into_any_element(),
        };
        let about = match &row.about {
            About::Agent(a) => {
                let (state, color) = agent_state(a);
                let says = match &a.open_request {
                    Some(request) if a.needs_you => request.clone(),
                    _ => state.to_owned(),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .min_w_0()
                    .child(text(a.title.clone(), style::text()))
                    .child(note(says).text_color(color))
            }
            About::Shell(s) => div()
                .flex()
                .items_center()
                .gap(style::r(8.))
                .min_w_0()
                .child(text(s.name().to_owned(), style::text()))
                .child(note(if s.is_live() { "running" } else { "exited" }.into())),
            About::Past(hit) => {
                let title = match hit.title.trim() {
                    "" => sidebar::model::UNTITLED.to_owned(),
                    t => t.lines().next().unwrap_or_default().to_owned(),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .min_w_0()
                    .child(text(title, style::muted()))
                    .child(note(crate::search::harness_name(hit.harness).to_owned()))
            }
            About::Nothing => div(),
        };
        let pr = (row.worktree)
            .and_then(|w| w.pr.as_ref())
            .map(|pr| sidebar::pr_badge(SharedString::from(format!("overview-pr-{n}")), pr, true));
        let diff = (row.worktree)
            .and_then(|w| w.diff)
            .filter(|d| d.files > 0)
            .map(|d| {
                div()
                    .flex()
                    .gap(style::r(6.))
                    .ty(style::ty::CAPTION.mono())
                    .child(
                        div()
                            .text_color(style::run())
                            .child(SharedString::from(format!("+{}", d.added))),
                    )
                    .child(
                        div()
                            .text_color(style::fail())
                            .child(SharedString::from(format!("−{}", d.deleted))),
                    )
            });
        let remove = (row.bucket == Bucket::Done)
            .then_some(row.worktree)
            .flatten()
            .map(|w| {
                let worktree = WorktreeRef {
                    project: self
                        .overview
                        .as_ref()
                        .map_or_else(|| ProjectId(String::new()), |o| o.project.clone()),
                    path: w.path.clone(),
                };
                div()
                    .id(SharedString::from(format!("overview-remove-{n}")))
                    .px(style::r(6.))
                    .rounded(style::radius::R4)
                    .ty(style::ty::CAPTION)
                    .text_color(style::muted())
                    .cursor_pointer()
                    .hover(|s| s.bg(style::hover()).text_color(style::text()))
                    .child("Remove…")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.pending_sheet = Some(PendingSheet::Remove(worktree.clone()));
                        cx.notify();
                    }))
            });
        line(format!("overview-row-{n}"), selected)
            .child(cell(14.).justify_center().child(mark))
            .child(
                cell(190.).child(
                    text(
                        row.label.clone(),
                        if quiet { style::muted() } else { style::text() },
                    )
                    .ty(style::ty::CODE),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .child(about)
                    .children((row.more > 0).then(|| note(format!("+{}", row.more))))
                    .children(row.base.map(|base| note(format!("onto {base}")))),
            )
            .child(cell(96.).children(pr))
            .child(cell(84.).justify_end().children(diff))
            .child(
                cell(44.)
                    .justify_end()
                    .children(row.last_ms.map(|at| note(sidebar::ago(at, now)))),
            )
            .children(removable.then(|| cell(64.).justify_end().children(remove)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.overview_activate(n, cx)))
    }
}

/// `text`, cut to `max` characters with an ellipsis.
fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_owned(),
    }
}

/// A group's title above its lines; `spaced` away from the lines before
/// it.
fn heading(title: &'static str, spaced: bool) -> Div {
    div()
        .pl(style::r(8.))
        .pb(style::r(4.))
        .when(spaced, |d| d.pt(style::r(14.)))
        .ty(style::ty::CAPTION)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::faint())
        .child(title.to_uppercase())
}

/// One of the page's lines, which takes a click; `selected` by the
/// keyboard.
fn line(id: String, selected: bool) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .h(style::r(30.))
        .px(style::r(8.))
        .flex()
        .items_center()
        .gap(style::r(10.))
        .rounded(style::radius::R6)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .when(selected, |d| d.bg(style::sel()))
}

/// A line's column, `width` px wide whatever it holds.
fn cell(width: f32) -> Div {
    div()
        .flex_none()
        .w(style::r(width))
        .min_w_0()
        .flex()
        .items_center()
        .overflow_hidden()
}

/// A line's text, which gives way to what follows it.
fn text(text: String, color: Rgba) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .ty(style::ty::UI)
        .text_color(color)
        .child(SharedString::from(text))
}

/// What a line says faintly beside its text.
fn note(text: String) -> Div {
    div()
        .flex_none()
        .max_w(relative(0.6))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(SharedString::from(text))
}

/// One of the page's lesser actions.
fn quiet(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(style::r(8.))
        .py(style::r(4.))
        .rounded(style::radius::R6)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_goes_where_its_most_pressing_state_puts_it() {
        let merged = Some(PrState::Merged);
        // Live work outranks what its pull request says.
        assert_eq!(bucket(true, true, false, merged, false), Bucket::NeedsYou);
        assert_eq!(
            bucket(false, true, false, merged, false),
            Bucket::InProgress
        );
        assert_eq!(bucket(false, false, false, merged, true), Bucket::Done);
        assert_eq!(
            bucket(false, false, false, Some(PrState::Closed), false),
            Bucket::Done
        );
        assert_eq!(
            bucket(false, false, false, Some(PrState::Draft), false),
            Bucket::Open
        );
        assert_eq!(bucket(false, false, false, None, true), Bucket::Open);
        // The main worktree is never folded away.
        assert_eq!(bucket(false, false, true, None, false), Bucket::Open);
        assert_eq!(bucket(false, false, false, None, false), Bucket::Quiet);
        assert!(Bucket::NeedsYou < Bucket::InProgress && Bucket::Done < Bucket::Quiet);
    }

    #[test]
    fn a_past_session_belongs_to_the_innermost_worktree_it_ran_in() {
        let roots = ["/code/acme", "/code/acme/wt/login", "/code/acme-docs"];
        let of = |cwd| innermost(roots.into_iter(), cwd);
        assert_eq!(of("/code/acme"), Some("/code/acme"));
        assert_eq!(of("/code/acme/src"), Some("/code/acme"));
        assert_eq!(of("/code/acme/wt/login/src"), Some("/code/acme/wt/login"));
        // A sibling whose name only starts the same is another worktree.
        assert_eq!(of("/code/acme-docs/guide"), Some("/code/acme-docs"));
        assert_eq!(of("/code/other"), None);
    }

    #[test]
    fn clips_a_long_name() {
        assert_eq!(clip("say hello", 32), "say hello");
        assert_eq!(clip("start the dev server", 9), "start the…");
    }
}
