//! What Chasm's processes use, in the window: the jobs topic feeding the
//! sidebar's chips and the status bar, a worktree's hover card, and the
//! Processes popover. While a card or the popover shows, chasmd samples
//! what it shows every 2 s.

use std::rc::Rc;

use chasm_client::View;
use chasm_protocol::layout::Binding;
use chasm_protocol::{JobsSnapshot, WorktreeRef};
use gpui::{
    Anchor, AnyElement, ClickEvent, Context, Entity, FocusHandle, KeyDownEvent, MouseDownEvent,
    Pixels, Point, ScrollHandle, Window, anchored, deferred, div, point, prelude::*, px,
};

use super::{Notice, Shell};
use crate::actions::draft::describe;
use crate::actions::focus::FocusOp;
use crate::resources::view::{self as res, Table, TableView};
use crate::resources::{self, Chips, Latest, Ports, Strays};
use crate::sidebar::menu::AgentProcess;
use crate::sidebar::model::{AgentRow, ProjectGroup, SidebarModel, WorktreeGroup};
use crate::sidebar::{self};
use crate::style;
use crate::style::Typed as _;
use crate::sync::Acked;
use chasm_protocol::ActResult;

/// The open Processes popover.
pub struct Open {
    /// One worktree's processes, or every worktree's.
    pub scope: Option<WorktreeRef>,
    /// Where it opened from: above this point for every worktree, beside
    /// the sidebar at its height for one.
    at: Point<Pixels>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// Its worktrees' tables, in order, each drawn only as it changes.
    tables: Vec<(WorktreeRef, Entity<TableView>)>,
    /// Turns the tables' spinners without drawing the tables.
    spinners: Entity<crate::icons::Spinners>,
    /// The app's footprint at open or at the latest jobs update.
    app_footprint: Option<u64>,
    /// What its head showed when last drawn.
    head: Option<HeadKey>,
    /// The sample and index its tables were last brought up to, and
    /// whether the user could act.
    synced: Option<(Rc<JobsSnapshot>, Rc<SidebarModel>, bool)>,
}

/// The popover's memory summary and idle-agent offer.
#[derive(PartialEq)]
struct HeadKey {
    memory: Option<resources::MemorySummary>,
    pressure: bool,
    idle: usize,
    frees: String,
    can_act: bool,
}

/// `worktree`'s project and group in `model`.
pub(super) fn find<'a>(
    model: &'a SidebarModel,
    worktree: &WorktreeRef,
) -> Option<(&'a ProjectGroup, &'a WorktreeGroup)> {
    let p = model.projects.iter().find(|p| p.id == worktree.project)?;
    let w = p.worktrees.iter().find(|w| w.path == worktree.path)?;
    Some((p, w))
}

impl Shell {
    /// A new jobs snapshot: the global the tooltips and menus read, the
    /// chips and the status bar; drawn again only where it shows.
    pub(super) fn jobs_changed(&mut self, cx: &mut Context<Self>) {
        let jobs = match self.hub.read(cx).view(&self.jobs) {
            Some((View::Jobs(s), _)) => Some(Rc::new(JobsSnapshot::clone(s))),
            _ => None,
        };
        let now = sidebar::now_ms();
        let chips = jobs.as_ref().map(|s| Chips::of(s, now)).unwrap_or_default();
        let ports = jobs.as_deref().map(Ports::of).unwrap_or_default();
        let strays = (jobs.as_ref())
            .map(|s| Strays::of(s, now, self.outside_processes))
            .unwrap_or_default();
        cx.set_global(Latest {
            jobs: jobs.clone(),
            model: self.model.clone(),
        });
        let peeking = self.peek.read(cx).shown().is_some();
        let carded = self.worktree_hover.read(cx).shown().is_some();
        let mut redraw = chips != self.chips
            || ports != self.ports
            || strays != self.strays
            || peeking
            || carded;
        // The popover's tables draw themselves as they change; the shell
        // only for its head or which tables it lists.
        if self.processes.is_some() {
            if let Some(open) = &mut self.processes
                && open.scope.is_none()
            {
                open.app_footprint = resources::app_footprint();
            }
            match &jobs {
                Some(s) => {
                    redraw |= self.sync_tables(s, cx);
                    let head = self.head_key(s, cx);
                    if let Some(open) = &mut self.processes
                        && open.head.as_ref() != Some(&head)
                    {
                        open.head = Some(head);
                        redraw = true;
                    }
                }
                None => redraw = true,
            }
        }
        if redraw {
            self.chips = chips;
            self.ports = ports;
            self.stray_shape = strays.shape();
            self.strays = strays;
            cx.notify();
        }
        self.refresh_status(cx);
    }

    /// Keeps `Latest`'s names current with the index.
    pub(super) fn jobs_model_changed(&mut self, cx: &mut Context<Self>) {
        let jobs = Latest::get(cx);
        cx.set_global(Latest {
            jobs,
            model: self.model.clone(),
        });
    }

    /// Asks chasmd to sample often what this window shows the numbers
    /// of: the hovered worktree, the popover's, or every one, and the
    /// ports its sidebar shows; nothing while the window is hidden.
    pub(super) fn sync_jobs_watch(&mut self, cx: &mut Context<Self>) {
        let mut want = chasm_client::JobsWatch::default();
        if self.window_visible {
            want.ports = true;
            if let Some(open) = &self.processes {
                match &open.scope {
                    Some(w) => want.worktrees.push(w.clone()),
                    None => want.all_worktrees = true,
                }
            }
            if let Some((w, _)) = self.worktree_hover.read(cx).shown()
                && !want.worktrees.contains(w)
            {
                want.worktrees.push(w.clone());
            }
        }
        if want != self.jobs_watch {
            self.jobs_watch = want.clone();
            let owner = cx.entity_id();
            self.hub.update(cx, |hub, _| hub.watch_jobs(owner, want));
        }
    }

    /// Tells chasmd what this window shows, which it doesn't remove on
    /// merge: the active tab's worktree and its panes' sessions and
    /// terminals, and the worktree a removal sheet reviews; nothing while
    /// the window is hidden.
    pub(super) fn sync_showing(&mut self, cx: &mut Context<Self>) {
        let mut showing = chasm_client::Showing::default();
        if self.window_visible {
            if let Some(tab) = &self.tab {
                showing.worktrees.push(tab.worktree.clone());
                for (_, binding) in tab.visible() {
                    match binding {
                        Binding::Agent { session } => showing.sessions.push(session),
                        Binding::Terminal { terminal } => showing.terminals.push(terminal),
                    }
                }
            }
            if let Some(worktree) = self.sheet_worktree(cx)
                && !showing.worktrees.contains(&worktree)
            {
                showing.worktrees.push(worktree);
            }
        }
        if self.told_showing.as_ref() != Some(&showing) {
            self.told_showing = Some(showing.clone());
            self.hub.update(cx, |hub, _| hub.showing(showing));
        }
    }

    /// The worktree the sheet shown reviews for removal.
    fn sheet_worktree(&self, cx: &Context<Self>) -> Option<WorktreeRef> {
        let (view, _) = self.sheet.as_ref()?;
        let sheet = view
            .clone()
            .downcast::<crate::remove_worktree::RemoveWorktree>()
            .ok()?;
        Some(sheet.read(cx).worktree().clone())
    }

    /// The status bar's item: the popover for every worktree, or closes
    /// it.
    pub(super) fn toggle_processes(
        &mut self,
        x: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.processes.as_ref().is_some_and(|o| o.scope.is_none()) {
            return self.close_processes(cx);
        }
        let bottom =
            window.viewport_size().height - style::height::H26.to_pixels(window.rem_size());
        self.show_processes(None, point(x, bottom - px(8.)), window, cx);
    }

    /// The popover for every worktree from the palette or a key, or
    /// closes it.
    pub(super) fn toggle_all_processes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.processes.as_ref().is_some_and(|o| o.scope.is_none()) {
            return self.close_processes(cx);
        }
        self.open_processes(None, window, cx);
    }

    /// The popover for `scope`, from a menu or the palette.
    pub(super) fn open_processes(
        &mut self,
        scope: Option<WorktreeRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = match &scope {
            // Beside the sidebar, where the worktree's menu was.
            Some(_) => window.mouse_position(),
            None => {
                let rem = window.rem_size();
                let bottom = window.viewport_size().height - style::height::H26.to_pixels(rem);
                point(
                    style::r(self.sidebar_width + 8.).to_pixels(rem),
                    bottom - px(8.),
                )
            }
        };
        self.show_processes(scope, at, window, cx);
    }

    fn show_processes(
        &mut self,
        scope: Option<WorktreeRef>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.worktree_hover.update(cx, |h, cx| h.dismiss(false, cx));
        self.peek.update(cx, |p, cx| p.dismiss(false, cx));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.processes = Some(Open {
            app_footprint: scope.is_none().then(resources::app_footprint).flatten(),
            scope,
            at,
            focus,
            scroll: ScrollHandle::new(),
            tables: Vec::new(),
            spinners: cx.new(|_| crate::icons::Spinners::new(Vec::new())),
            head: None,
            synced: None,
        });
        self.sync_jobs_watch(cx);
        self.refresh_status(cx);
        cx.notify();
    }

    pub(super) fn close_processes(&mut self, cx: &mut Context<Self>) {
        if self.processes.take().is_some() {
            self.focus_selected = true;
            self.sync_jobs_watch(cx);
            self.refresh_status(cx);
            cx.notify();
        }
    }

    /// Ends a hover whose heading the sidebar no longer draws, or that
    /// an overlay covers or a hidden window keeps, and the popover of a worktree
    /// that went or under an overlay that opened.
    pub(super) fn reconcile_resources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        let overlaid = self.overlays_panes();
        if let Some(open) = &self.processes
            && (overlaid
                || open
                    .scope
                    .as_ref()
                    .is_some_and(|w| find(&self.model, w).is_none()))
        {
            self.processes = None;
            self.focus_selected = true;
            changed = true;
        }
        let shows = self.window_visible && !self.covered();
        let listed: Vec<WorktreeRef> = if self.worktree_hover.read(cx).idle() {
            Vec::new()
        } else if shows {
            (self.focus_model(cx).projects.iter())
                .filter(|p| !p.folded)
                .flat_map(|p| p.cards.iter().map(|c| c.worktree.clone()))
                .collect()
        } else {
            Vec::new()
        };
        changed |= self
            .worktree_hover
            .update(cx, |h, _| h.reconcile(|w| listed.contains(w)));
        if changed {
            self.sync_jobs_watch(cx);
            self.refresh_status(cx);
            window.refresh();
        }
    }

    /// What an agent's menu says of its process.
    pub(super) fn agent_process(&self, row: &AgentRow, cx: &gpui::App) -> AgentProcess {
        let jobs = Latest::get(cx);
        let rt = jobs.as_ref().and_then(|s| resources::runtime(s, row.id));
        AgentProcess {
            frees: rt.map(|j| j.footprint),
            blocker: resources::stop_blocker(row, jobs.as_deref())
                .filter(|_| sidebar::has_process(row)),
            flagged: rt
                .filter(|j| j.runaway.is_some())
                .map(|j| (j.pid, j.start_us)),
            run: rt.and_then(|j| j.run),
        }
    }

    /// Stops each agent's process, of the run sampled, as the popover's
    /// Stop does.
    fn stop_agents(
        &mut self,
        agents: &[(chasm_model::SessionId, Option<chasm_model::RunSeq>)],
        cx: &mut Context<Self>,
    ) {
        for (session, run) in agents {
            self.focus_act(*session, FocusOp::StopAgent(*run), cx);
        }
    }

    /// Stops the job process `pid` started at `start_us` leads, running
    /// `command`: chasmd finds it again and stops it by what started it.
    /// Once at a time, and only while chasmd can act, so a stop never waits
    /// to be sent.
    pub(super) fn stop_job(
        &mut self,
        pid: i32,
        start_us: u64,
        command: String,
        cx: &mut Context<Self>,
    ) {
        if !self.hub.read(cx).state().can_act() {
            self.notice = Some(Notice::Failed(format!(
                "Couldn't stop {command}: chasmd isn't connected"
            )));
            return cx.notify();
        }
        if (self.stopping_jobs.iter()).any(|s| (s.pid, s.start_us) == (pid, start_us)) {
            return;
        }
        let action = chasm_protocol::Action::StopJob { pid, start_us };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.stopping_jobs.push(super::StoppingJob {
            id,
            pid,
            start_us,
            command,
        });
    }

    /// Whether `acked` answers a `StopJob`; a refusal shows as a notice.
    pub(super) fn job_stop_acked(&mut self, acked: &Acked, cx: &mut Context<Self>) -> bool {
        let Some(at) = (self.stopping_jobs.iter()).position(|s| s.id == acked.id) else {
            return false;
        };
        let command = self.stopping_jobs.remove(at).command;
        if let ActResult::Rejected { reason } = &acked.result {
            self.notice = Some(Notice::Failed(format!(
                "Couldn't stop {command}: {}",
                describe(reason)
            )));
            cx.notify();
        }
        true
    }

    /// The popover's Stops, if the user can act.
    fn stop_callback(&self, cx: &Context<Self>) -> Option<res::Stops> {
        let me = cx.entity().downgrade();
        self.hub.read(cx).state().can_act().then(|| {
            let agent_me = me.clone();
            res::Stops {
                agent: Rc::new(move |session, run, _: &mut Window, cx: &mut gpui::App| {
                    let _ = agent_me.update(cx, |this, cx| this.stop_agents(&[(session, run)], cx));
                }),
                job: Rc::new(
                    move |job: &chasm_protocol::Job, _: &mut Window, cx: &mut gpui::App| {
                        let (pid, start_us, command) = (job.pid, job.start_us, job.command.clone());
                        let _ = me.update(cx, |this, cx| this.stop_job(pid, start_us, command, cx));
                    },
                ),
            }
        })
    }

    /// The worktrees the open popover lists, in order.
    fn popover_groups<'a>(
        &'a self,
        open: &Open,
        s: &JobsSnapshot,
    ) -> Vec<(&'a ProjectGroup, &'a WorktreeGroup)> {
        match &open.scope {
            Some(w) => find(&self.model, w).into_iter().collect(),
            None => res::by_memory(&self.model, s)
                .into_iter()
                .map(|(p, w, _)| (p, w))
                .collect(),
        }
    }

    /// The open popover's idle agents and what stopping them frees.
    fn popover_idle(
        &self,
        open: &Open,
        s: &JobsSnapshot,
    ) -> (
        Vec<(chasm_model::SessionId, Option<chasm_model::RunSeq>)>,
        u64,
    ) {
        let rows = self.model.agents().filter(|a| match &open.scope {
            Some(w) => {
                find(&self.model, w).is_some_and(|(_, g)| g.agents.iter().any(|x| x.id == a.id))
            }
            None => true,
        });
        resources::idle_agents(rows, s)
    }

    fn head_key(&self, s: &JobsSnapshot, cx: &Context<Self>) -> HeadKey {
        let (idle, frees) = match &self.processes {
            Some(open) => self.popover_idle(open, s),
            None => (Vec::new(), 0),
        };
        HeadKey {
            memory: self.processes.as_ref().and_then(|open| {
                open.scope
                    .is_none()
                    .then(|| resources::MemorySummary::of(s, open.app_footprint))
            }),
            pressure: resources::under_pressure(s),
            idle: idle.len(),
            frees: crate::fmt::bytes(frees),
            can_act: self.hub.read(cx).state().can_act(),
        }
    }

    /// Brings the open popover's tables up to sample `s`, keeping each
    /// worktree's view: whether the tables it lists changed.
    fn sync_tables(&mut self, s: &Rc<JobsSnapshot>, cx: &mut Context<Self>) -> bool {
        let Some(open) = &self.processes else {
            return false;
        };
        // Spinners draw the window each frame; the tables only change
        // with what they show.
        let can_act = self.hub.read(cx).state().can_act();
        if open.synced.as_ref().is_some_and(|(was, model, could)| {
            Rc::ptr_eq(was, s) && Rc::ptr_eq(model, &self.model) && *could == can_act
        }) {
            return false;
        }
        let want: Vec<WorktreeRef> = self
            .popover_groups(open, s)
            .into_iter()
            .map(|(p, g)| WorktreeRef {
                project: p.id.clone(),
                path: g.path.clone(),
            })
            .collect();
        let heading = open.scope.is_none();
        let stop = self.stop_callback(cx);
        let model = self.model.clone();
        let shell = cx.entity_id();
        let Some(open) = &mut self.processes else {
            return false;
        };
        open.synced = Some((s.clone(), model.clone(), can_act));
        let mut old = std::mem::take(&mut open.tables);
        let changed = want.len() != old.len() || want.iter().zip(&old).any(|(w, (o, _))| w != o);
        for w in want {
            let view = match old.iter().position(|(o, _)| *o == w) {
                Some(at) => old.swap_remove(at).1,
                None => cx.new(|cx| TableView::new(shell, cx)),
            };
            view.update(cx, |t, cx| {
                t.set(s, &model, (&w, heading), stop.clone(), cx)
            });
            open.tables.push((w, view));
        }
        if changed {
            let scopes = open.tables.iter().map(|(_, t)| t.entity_id()).collect();
            open.spinners.update(cx, |l, _| l.set_scopes(scopes));
        }
        changed
    }

    /// The hovered worktree's card and the popover, over everything.
    pub(super) fn resource_overlays(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some(s) = Latest::get(cx) else {
            // Dismissable before chasmd's first sample comes.
            if let Some(open) = &self.processes {
                out.push(self.popover(open, None, window, cx));
            }
            return out;
        };
        let rem = window.rem_size();
        let beside = style::r(self.sidebar_width + 8.).to_pixels(rem);
        let hover = self
            .worktree_hover
            .read(cx)
            .shown()
            .map(|(w, at)| (w.clone(), at));
        if let Some((worktree, at)) = hover
            && !self.covered()
            && let Some((project, group)) = find(&self.model, &worktree)
            && let Some(card) = res::card(&Table {
                snapshot: &s,
                project,
                group,
                model: &self.model,
                stop: None,
                links: false,
                listed: Some(self.outside_processes),
            })
        {
            out.push(
                deferred(
                    anchored()
                        .position(point(beside, at.y - style::r(14.).to_pixels(rem)))
                        .snap_to_window_with_margin(px(8.))
                        .child(card.occlude()),
                )
                .with_priority(1)
                .into_any_element(),
            );
        }
        if self.processes.is_some() {
            self.sync_tables(&s, cx);
        }
        if let Some(open) = &self.processes {
            out.push(self.popover(open, Some(&s), window, cx));
        }
        out
    }

    fn popover(
        &self,
        open: &Open,
        s: Option<&Rc<chasm_protocol::JobsSnapshot>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let me = cx.entity().downgrade();
        let close = me.clone();
        let on_close = move |_: &ClickEvent, _: &mut Window, cx: &mut gpui::App| {
            let _ = close.update(cx, |this, cx| this.close_processes(cx));
        };
        let body: Vec<AnyElement> = match s {
            Some(s) => self.popover_body(open, s, on_close, cx),
            None => vec![
                res::processes_head(on_close).into_any_element(),
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child("Sampling processes…")
                    .into_any_element(),
            ],
        };
        let rem = window.rem_size();
        let viewport = window.viewport_size();
        let bar = style::height::H26.to_pixels(rem);
        // A press on the status bar toggles it there.
        let dismiss = me.clone();
        let outside = move |e: &MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
            if e.position.y >= viewport.height - bar {
                return;
            }
            let _ = dismiss.update(cx, |this, cx| this.close_processes(cx));
        };
        let escape = me.clone();
        let panel = res::frame(res::POPOVER_WIDTH)
            .id("processes")
            .track_focus(&open.focus)
            .on_key_down(move |e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    let _ = escape.update(cx, |this, cx| this.close_processes(cx));
                }
            })
            .on_mouse_down_out(outside)
            .max_h(viewport.height - style::r(90.).to_pixels(rem))
            .overflow_y_scroll()
            .track_scroll(&open.scroll)
            .occlude()
            .children(body)
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(res::CPU_NOTE),
            )
            // After the tables: their spinners turn over them.
            .child(open.spinners.clone())
            .child(chasm_ui::scroll_edges::scroll_edges(&open.scroll));
        let placed = match &open.scope {
            Some(_) => anchored().position(point(
                style::r(self.sidebar_width + 8.).to_pixels(rem),
                open.at.y - style::r(14.).to_pixels(rem),
            )),
            None => anchored().anchor(Anchor::BottomLeft).position(open.at),
        };
        deferred(placed.snap_to_window_with_margin(px(8.)).child(panel))
            .with_priority(1)
            .into_any_element()
    }

    /// The popover's head, idle line and tables, from sample `s`.
    fn popover_body(
        &self,
        open: &Open,
        s: &Rc<chasm_protocol::JobsSnapshot>,
        on_close: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let me = cx.entity().downgrade();
        let can_act = self.hub.read(cx).state().can_act();
        let (idle, frees) = self.popover_idle(open, s);
        let on_stop_idle = can_act.then(|| {
            let idle = idle.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                let _ = me.update(cx, |this, cx| this.stop_agents(&idle, cx));
            }
        });
        let [head, idle_line] = res::popover_head(s, (idle.len(), frees), on_close, on_stop_idle);
        // Laid out at the height each last drew at, not drawn again; one
        // not drawn yet draws to find it.
        let tables = open.tables.iter().map(|(_, t)| match t.read(cx).height() {
            Some(h) => {
                let mut d = div().w_full().flex_none().h(h);
                t.clone().cached(d.style().clone()).into_any_element()
            }
            None => t.clone().into_any_element(),
        });
        let empty = open.tables.is_empty().then(|| {
            div()
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child("Nothing Chasm started is running.")
                .into_any_element()
        });
        head.into_iter()
            .chain(open.scope.is_none().then(|| {
                res::memory_summary(resources::MemorySummary::of(s, open.app_footprint))
                    .into_any_element()
            }))
            .chain(idle_line)
            .chain(tables)
            .chain(empty)
            .collect()
    }
}
