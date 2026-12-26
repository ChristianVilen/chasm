//! What Chasm's processes use, in the window: the jobs topic feeding the
//! sidebar's chips and the status bar, a worktree's hover card, and the
//! Processes popover. While a card or the popover shows, chasmd samples
//! what it shows every 2 s.

use chasm_ui::float::Floats as _;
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
use crate::sidebar::model::{AgentRow, SidebarModel};
use crate::sidebar::peek::{self, Preview};
use crate::sidebar::{self};
use crate::style;
use crate::style::Typed as _;
use crate::sync::Acked;
use crate::workspace::{self, Selection};
use chasm_model::SessionId;
use chasm_protocol::ActResult;

/// Whether the system says what the desktop app's memory is made of.
const APP_PARTS: bool = cfg!(target_os = "macos");

/// The width of a heading's card that tells of a merge, as an agent's.
const MERGE_CARD_WIDTH: f32 = 330.;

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
    tables: Vec<(res::Group, Entity<TableView>)>,
    /// Turns the tables' spinners without drawing the tables.
    spinners: Entity<crate::icons::Spinners>,
    pending: Option<Pending>,
    /// What its head showed when last drawn.
    head: Option<HeadKey>,
    /// The desktop app's parts, while listed: `Some(None)` where they
    /// can't be measured.
    parts: Option<Option<resources::AppBreakdown>>,
    /// The sample and index its tables were last brought up to, and
    /// whether the user could act.
    synced: Option<(Rc<JobsSnapshot>, Rc<SidebarModel>, bool)>,
}

enum Pending {
    Agents(Vec<(chasm_model::SessionId, Option<chasm_model::RunSeq>)>),
    Job {
        pid: i32,
        start: u64,
        command: String,
        owner: chasm_protocol::JobOwner,
    },
}

/// The popover's memory summary and idle-agent offer.
#[derive(PartialEq)]
struct HeadKey {
    memory: Option<resources::MemorySummary>,
    parts: Option<Option<Vec<String>>>,
    host: chasm_protocol::Host,
    idle: usize,
    frees: String,
    can_act: bool,
}

impl Shell {
    /// A new jobs snapshot: the global the tooltips and menus read, the
    /// chips and the status bar; drawn again only where it shows.
    pub(super) fn jobs_changed(&mut self, cx: &mut Context<Self>) {
        let jobs = match self.hub.read(cx).view(&self.jobs) {
            Some((View::Jobs(s), _)) => {
                let mut s = JobsSnapshot::clone(s);
                if !self.host.id().is_local() {
                    // They name the server's own router.
                    let ports = s.jobs.iter_mut().flat_map(|j| &mut j.ports);
                    ports.for_each(|p| p.named_url = None);
                }
                Some(Rc::new(s))
            }
            _ => None,
        };
        let now = sidebar::now_ms();
        let chips = jobs.as_ref().map(|s| Chips::of(s, now)).unwrap_or_default();
        let ports = jobs.as_deref().map(Ports::of).unwrap_or_default();
        let strays = (jobs.as_ref())
            .map(|s| Strays::of(s, now, self.outside_processes))
            .unwrap_or_default();
        // Listed parts are measured with the footprint they add up to.
        let parts = self.measure_app_parts(cx);
        let app = parts.flatten().map(|b| b.total);
        let latest = Latest {
            memory: jobs
                .as_ref()
                .map(|s| match self.host.id().is_local() {
                    true => resources::Memory::of(s, app.or_else(resources::app_footprint)),
                    false => resources::Memory::of_server(s),
                })
                .unwrap_or_default(),
            jobs: jobs.clone(),
            model: self.model.clone(),
        };
        Latest::set_for_host(self.host.id(), latest, cx);
        if let Some(jobs) = &jobs
            && let Some(registry) = crate::hosts::HostRegistry::try_global(cx)
            && let Some(entry) = registry.read(cx).entry(self.host.id())
            && let Some(forwards) = entry.forwards()
        {
            let ports = jobs.jobs.iter().flat_map(|job| &job.ports);
            forwards.set_listening(ports.map(|p| p.port).collect());
        }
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
        self.browsers_follow(cx);
        self.refresh_status(cx);
    }

    /// Keeps `Latest`'s names current with the index.
    pub(super) fn jobs_model_changed(&mut self, cx: &mut Context<Self>) {
        let jobs = Latest::get_for(self.host.id(), cx);
        let latest = Latest {
            memory: Latest::memory_for(self.host.id(), cx),
            jobs,
            model: self.model.clone(),
        };
        Latest::set_for_host(self.host.id(), latest, cx);
    }

    /// Asks chasmd to sample often what this window shows the numbers
    /// of: the hovered worktree, the popover's, or every one, and the
    /// ports its sidebar shows; nothing while the window is hidden.
    /// Whether that changed.
    pub(super) fn sync_jobs_watch(&mut self, cx: &mut Context<Self>) -> bool {
        let mut want = chasm_client::JobsWatch::default();
        // This machine's are sampled while the window shows a server too,
        // so that they are current once it shows this machine again.
        if self.host_visible() || (self.host.id().is_local() && self.window_visible) {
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
            if let Some(w) = self.hovered_worker(cx).and_then(|a| a.worktree.as_ref())
                && !want.worktrees.contains(w)
            {
                want.worktrees.push(w.clone());
            }
        }
        let changed = want != self.jobs_watch;
        if changed {
            self.jobs_watch = want.clone();
            let owner = cx.entity_id();
            self.hub.update(cx, |hub, _| hub.watch_jobs(owner, want));
        }
        changed
    }

    /// The nested worker whose row's card shows.
    pub(super) fn hovered_worker(&self, cx: &gpui::App) -> Option<&AgentRow> {
        let (session, _) = self.peek.read(cx).shown()?;
        self.model.agent(session).filter(|_| self.nested(session))
    }

    /// Tells chasmd what this window shows, which it doesn't remove on
    /// merge: the active tab's worktree and its panes' sessions and
    /// terminals, and the worktree a removal sheet reviews; nothing while
    /// the window is hidden.
    pub(super) fn sync_showing(&mut self, cx: &mut Context<Self>) {
        let mut showing = chasm_client::Showing::default();
        if self.host_visible() {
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
        let bottom = crate::titlebar::content_bounds(window).bottom()
            - style::height::H26.to_pixels(window.rem_size());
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
                let content = crate::titlebar::content_bounds(window);
                let bottom = content.bottom() - style::height::H26.to_pixels(rem);
                point(
                    content.left() + style::r(self.sidebar_width + 8.).to_pixels(rem),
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
        self.close_github(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.processes = Some(Open {
            pending: None,
            scope,
            at,
            focus,
            scroll: ScrollHandle::new(),
            tables: Vec::new(),
            spinners: cx.new(|_| crate::icons::Spinners::new(Vec::new())),
            head: None,
            synced: None,
            parts: None,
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
                    .is_some_and(|w| workspace::gone(&self.model, w)))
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
            // A `refresh` is dropped while the window draws.
            cx.defer_in(window, |_, _, cx| cx.notify());
        }
    }

    /// What an agent's menu says of its process.
    pub(super) fn agent_process(&self, row: &AgentRow, cx: &gpui::App) -> AgentProcess {
        let jobs = Latest::get_for(self.host.id(), cx);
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
                    let _ = agent_me.update(cx, |this, cx| {
                        this.request_stop(Pending::Agents(vec![(session, run)]), cx)
                    });
                }),
                job: Rc::new(
                    move |job: &chasm_protocol::Job, _: &mut Window, cx: &mut gpui::App| {
                        let _ = me.update(cx, |this, cx| {
                            this.request_stop(
                                Pending::Job {
                                    pid: job.pid,
                                    start: job.start_us,
                                    command: job.command.clone(),
                                    owner: job.owner.clone(),
                                },
                                cx,
                            )
                        });
                    },
                ),
            }
        })
    }

    fn request_stop(&mut self, pending: Pending, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.processes {
            open.pending = Some(pending);
            cx.notify();
        }
    }

    fn finish_stop(&mut self, confirm: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.processes.as_mut().and_then(|o| o.pending.take()) else {
            return;
        };
        cx.notify();
        if !confirm || !self.hub.read(cx).state().can_act() {
            return;
        }
        let Some(s) = Latest::get_for(self.host.id(), cx) else {
            return;
        };
        match pending {
            Pending::Job {
                pid,
                start,
                command,
                owner,
            } => {
                if s.jobs.iter().any(|j| {
                    j.pid == pid
                        && j.start_us == start
                        && resources::stoppable(j)
                        && j.owner == owner
                        && j.command == command
                }) {
                    self.stop_job(pid, start, command, cx);
                } else {
                    self.notice = Some(Notice::Failed(
                        "The selected process changed or ended.".into(),
                    ));
                }
            }
            Pending::Agents(mut ids) => {
                if let Some(open) = &self.processes {
                    let (now, _) = self.popover_idle(open, &s);
                    ids.retain(|id| now.contains(id));
                    if ids.is_empty() {
                        self.notice = Some(Notice::Failed(
                            "The selected agents are no longer idle.".into(),
                        ));
                    } else {
                        self.stop_agents(&ids, cx);
                    }
                }
            }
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
        match &open.scope {
            Some(w) => {
                let agents = self
                    .model
                    .worktree(w)
                    .into_iter()
                    .flat_map(|(_, g)| &g.agents);
                resources::idle_agents(agents, s)
            }
            None => resources::idle_agents(self.model.agents(), s),
        }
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
                    .then(|| Latest::memory_for(self.host.id(), cx).summary())
            }),
            parts: (self.processes.as_ref())
                .and_then(|open| open.parts)
                .map(|b| b.map(|b| b.summary())),
            host: s.host.clone(),
            idle: idle.len(),
            frees: crate::fmt::bytes(frees),
            can_act: self.hub.read(cx).state().can_act(),
        }
    }

    /// Measures the desktop app's parts if the popover lists them, and
    /// keeps them for it: `None` if it doesn't.
    fn measure_app_parts(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Option<resources::AppBreakdown>> {
        self.processes.as_ref()?.parts?;
        let terminals = (self.terminals.values())
            .map(|m| m.pane.read(cx).held_bytes(cx) as u64)
            .sum();
        let images = crate::chat::attachments::decoded_image_bytes(cx) as u64;
        let parts = chasm_run::sample::own_memory()
            .map(|own| resources::AppBreakdown::of(own, terminals, images));
        if let Some(open) = &mut self.processes {
            open.parts = Some(parts);
        }
        Some(parts)
    }

    /// Lists the desktop app's parts under its row, or folds them.
    fn toggle_app_parts(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.processes else {
            return;
        };
        open.parts = match open.parts {
            Some(_) => None,
            None => Some(None),
        };
        self.jobs_changed(cx);
        cx.notify();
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
        let mut want = res::sections(&self.model, s, open.scope.as_ref());
        // Keep targets still between samples. New worktrees precede the outside group.
        want.sort_by_key(|section| {
            (
                section.group == res::Group::Outside,
                open.tables
                    .iter()
                    .position(|(g, _)| *g == section.group)
                    .unwrap_or(usize::MAX),
            )
        });
        let stop = self.stop_callback(cx);
        let model = self.model.clone();
        let shell = cx.entity_id();
        let me = cx.entity().downgrade();
        let open_port = (!self.host.id().is_local()).then(|| -> res::OpenServerPort {
            Rc::new(move |port, cx| {
                let _ = me.update(cx, |this, cx| this.open_server_page(port, cx));
            })
        });
        let Some(open) = &mut self.processes else {
            return false;
        };
        open.synced = Some((s.clone(), model.clone(), can_act));
        let mut old = std::mem::take(&mut open.tables);
        let changed =
            want.len() != old.len() || want.iter().zip(&old).any(|(w, (o, _))| &w.group != o);
        for section in want {
            let w = section.group.clone();
            let view = match old.iter().position(|(o, _)| *o == w) {
                Some(at) => old.swap_remove(at).1,
                None => cx.new(|cx| TableView::new(shell, open_port.clone(), cx)),
            };
            view.update(cx, |t, cx| t.set(s, &model, section, stop.clone(), cx));
            open.tables.push((w, view));
        }
        if changed {
            let scopes = open.tables.iter().map(|(_, t)| t.entity_id()).collect();
            open.spinners.update(cx, |l, _| l.set_scopes(scopes));
        }
        changed
    }

    /// The merge the hovered worktree's card, or its nested worker's,
    /// tells of.
    fn hovered_merge(&self, cx: &gpui::App) -> Option<crate::sidebar::merge::Merge> {
        let worktree = match self.worktree_hover.read(cx).shown() {
            Some((worktree, _)) => worktree,
            None => self.hovered_worker(cx)?.worktree.as_ref()?,
        };
        self.worktree_ops(cx).remove(worktree)?.merge
    }

    /// The name of the session the prompt of `preview` came from or is
    /// about, if an agent sent it or chasm on one.
    pub(super) fn prompt_sender(&self, preview: &Preview, cx: &gpui::App) -> Option<String> {
        use chasm_protocol::model::{ChasmSource, PromptSource};
        let Preview::Loaded(loaded) = preview else {
            return None;
        };
        let session = match loaded.prompt.as_ref()?.source.as_deref()? {
            PromptSource::Agent { session, .. }
            | PromptSource::Chasm {
                reason: ChasmSource::Report { session, .. },
            } => *session,
            PromptSource::Chasm { .. } => return None,
        };
        let rows = match self.hub.read(cx).view(&self.index) {
            Some((View::Index(rows), _)) => Some(rows),
            _ => None,
        };
        Some(crate::chat::sender::name(rows, session))
    }

    /// The card of nested worker `session`'s row, which stands for its
    /// worktree and its agent. While its chat is in view, the worktree's
    /// own card: the chat says the rest.
    fn worker_card(&self, session: SessionId, cx: &gpui::App) -> Option<gpui::Div> {
        if self.covered() {
            return None;
        }
        let row = self.model.agent(session)?;
        let worktree = row.worktree.as_ref()?;
        if self.selected() == Some(Selection::Agent(session)) {
            return self.worktree_card(worktree, cx);
        }
        let (project, group) = self.model.worktree(worktree)?;
        let now_ms = sidebar::now_ms();
        let preview = match self.peek.read(cx).shown() {
            Some((shown, preview)) if shown == session => preview,
            _ => &Preview::Loading,
        };
        let sender = self.prompt_sender(preview, cx);
        let idle_stop = cx.try_global::<sidebar::IdleStop>().copied();
        let said = peek::worker_side(
            preview,
            sender.as_deref(),
            row,
            now_ms,
            idle_stop.unwrap_or_default(),
        );
        let op = self.worktree_ops(cx).remove(worktree);
        if let Some(merge) = op.and_then(|op| op.merge) {
            return Some(res::nested_merge_card(merge.section(now_ms), said));
        }
        // Before chasmd's first sample, nothing is measured.
        let sample = Latest::get(cx).unwrap_or_else(|| {
            Rc::new(JobsSnapshot {
                sampled_at_ms: 0,
                host: chasm_protocol::Host {
                    cpus: 0,
                    memory: 0,
                    used: None,
                    pressure: None,
                },
                daemon_footprint: None,
                jobs: Vec::new(),
                removed: Vec::new(),
            })
        });
        let table = Table {
            snapshot: &sample,
            project,
            group,
            model: &self.model,
            listed: self.outside_processes,
            told: Some(res::Told {
                session,
                doing: peek::doing(row, now_ms),
            }),
        };
        Some(res::nested_card(&table, said))
    }

    /// Whether resting on nested worker `session`'s row shows its card.
    pub(super) fn worker_carded(&self, session: SessionId, cx: &gpui::App) -> bool {
        self.peek.read(cx).offers(session)
            && peek::eligible(self.model.agent(session), false)
            && self.worker_card(session, cx).is_some()
    }

    /// The card a hover of `worktree`'s heading shows: what its merge is at
    /// while it has one, else its processes, if it has any to tell of.
    fn worktree_card(&self, worktree: &WorktreeRef, cx: &gpui::App) -> Option<gpui::Div> {
        if self.covered() {
            return None;
        }
        let (project, group) = self.model.worktree(worktree)?;
        let op = self.worktree_ops(cx).remove(worktree);
        if let Some(merge) = op.and_then(|op| op.merge) {
            let section = merge.section(crate::sidebar::now_ms());
            return Some(res::frame(MERGE_CARD_WIDTH).child(section));
        }
        res::card(&Table {
            snapshot: &*Latest::get(cx)?,
            project,
            group,
            model: &self.model,
            listed: self.outside_processes,
            told: None,
        })
    }

    /// Whether resting on `worktree`'s heading shows its card.
    pub(super) fn worktree_carded(&self, worktree: &WorktreeRef, cx: &gpui::App) -> bool {
        !self.worktree_hover.read(cx).suppresses(worktree)
            && self.worktree_card(worktree, cx).is_some()
    }

    /// Whether a hovered worktree's card tells of a merge.
    pub(super) fn merge_carded(&self, cx: &gpui::App) -> bool {
        self.hovered_merge(cx).is_some()
    }

    /// The hovered worktree's card and the popover, over everything.
    pub(super) fn resource_overlays(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let sample = Latest::get_for(self.host.id(), cx);
        let rem = window.rem_size();
        let beside = crate::titlebar::content_bounds(window).left()
            + style::r(self.sidebar_width + 8.).to_pixels(rem);
        // Level with where the pointer rested, over everything.
        let beside_sidebar = |card: gpui::Div, at: Point<Pixels>| {
            deferred(
                anchored()
                    .position(point(beside, at.y - style::r(14.).to_pixels(rem)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card.occlude().floats()),
            )
            .with_priority(1)
            .into_any_element()
        };
        let hover = self
            .worktree_hover
            .read(cx)
            .shown()
            .map(|(w, at)| (w.clone(), at));
        if let Some((worktree, at)) = hover
            && let Some(card) = self.worktree_card(&worktree, cx)
        {
            out.push(beside_sidebar(
                card.debug_selector(|| "worktree-hover-card".into()),
                at,
            ));
        }
        let worker = (self.hovered_worker(cx).map(|a| a.id)).zip(self.peek.read(cx).shown_at());
        if let Some((session, at)) = worker
            && let Some(card) = self.worker_card(session, cx)
        {
            out.push(beside_sidebar(
                card.debug_selector(|| "worker-hover-card".into()),
                at,
            ));
        }
        let Some(s) = sample else {
            // Dismissable before chasmd's first sample comes.
            if let Some(open) = &self.processes {
                out.push(self.popover(open, None, window, cx));
            }
            return out;
        };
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
        let content = crate::titlebar::content_bounds(window);
        let bar = style::height::H26.to_pixels(rem);
        // A press on the status bar toggles it there.
        let dismiss = me.clone();
        let outside = move |e: &MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
            if e.position.y >= content.bottom() - bar {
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
                    let _ = escape.update(cx, |this, cx| {
                        if this.processes.as_ref().is_some_and(|o| o.pending.is_some()) {
                            this.finish_stop(false, cx)
                        } else {
                            this.close_processes(cx)
                        }
                    });
                }
            })
            .on_mouse_down_out(outside)
            .max_h(content.size.height - style::r(90.).to_pixels(rem))
            .max_w(content.size.width - px(16.))
            .gap(style::r(6.))
            .occlude()
            .floats()
            .children(body)
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(res::CPU_NOTE),
            )
            // After the tables: their spinners turn over them.
            .child(open.spinners.clone());
        let placed = match &open.scope {
            Some(_) => anchored().position(point(
                content.left() + style::r(self.sidebar_width + 8.).to_pixels(rem),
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
        let mut body = vec![res::processes_head(on_close).into_any_element()];
        if open.scope.is_none() {
            let me = me.clone();
            body.push(
                res::memory_summary(
                    Latest::memory_for(self.host.id(), cx).summary(),
                    self.model.multi(),
                    match open.parts {
                        _ if !APP_PARTS || !self.host.id().is_local() => res::AppParts::Unknown,
                        None => res::AppParts::Folded,
                        Some(parts) => res::AppParts::Shown(parts),
                    },
                    move |_, _, cx| {
                        let _ = me.update(cx, |this, cx| this.toggle_app_parts(cx));
                    },
                    cx,
                )
                .into_any_element(),
            );
        }
        if open.scope.is_none() || resources::under_pressure(s) {
            body.push(res::host(&res::machine_name(self.host.id(), cx), s).into_any_element());
        }
        if !idle.is_empty() {
            body.push(
                res::idle_line(
                    idle.len(),
                    frees,
                    can_act,
                    self.model.multi() && open.scope.is_none(),
                    move |_, _, cx| {
                        let _ = me.update(cx, |this, cx| {
                            this.request_stop(Pending::Agents(idle.clone()), cx)
                        });
                    },
                )
                .into_any_element(),
            );
        }
        body.push(res::columns().into_any_element());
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
        body.push(
            div()
                .id("process-list")
                .min_h_0()
                .flex_shrink(1.)
                .overflow_y_scroll()
                .track_scroll(&open.scroll)
                .children(tables)
                .children(empty)
                .child(chasm_ui::scroll_edges::scroll_edges(
                    "shell-processes-edges",
                    &open.scroll,
                ))
                .into_any_element(),
        );
        if let Some(pending) = &open.pending {
            let label = match pending {
                Pending::Agents(ids) => format!(
                    "Stop {} idle {}? Resume by sending a message.",
                    ids.len(),
                    if ids.len() == 1 { "agent" } else { "agents" }
                ),
                Pending::Job {
                    command: cmd,
                    owner,
                    ..
                } => format!(
                    "Stop {cmd} and its children{}?",
                    if matches!(owner, chasm_protocol::JobOwner::Stray {}) {
                        " outside Chasm"
                    } else {
                        ""
                    }
                ),
            };
            let mut line = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(style::r(6.))
                .child(div().flex_1().min_w_0().child(label));
            for (id, text, confirm) in [
                ("cancel-stop", "Cancel", false),
                ("confirm-stop", "Stop", true),
            ] {
                let me = cx.entity().downgrade();
                line = line.child(
                    crate::chat::ui::button(
                        id,
                        text,
                        crate::chat::ui::Tone::Secondary,
                        !confirm || can_act,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = me.update(cx, |this, cx| this.finish_stop(confirm, cx));
                    }),
                );
            }
            body.push(line.into_any_element());
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::sidebar_view::tests::mount;
    use super::*;

    #[gpui::test]
    fn the_app_row_lists_its_parts_until_folded(cx: &mut TestAppContext) {
        let (shell, cx) = mount(cx);
        let parts = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| (shell.read(cx).processes.as_ref()).and_then(|o| o.parts))
        };
        cx.update(|window, cx| shell.update(cx, |s, cx| s.open_processes(None, window, cx)));
        cx.run_until_parked();
        assert_eq!(parts(cx), None);

        shell.update(cx, |s, cx| s.toggle_app_parts(cx));
        cx.run_until_parked();
        let listed = parts(cx).expect("listed");
        if APP_PARTS {
            let b = listed.expect("measured");
            assert_eq!(
                b.parts().iter().map(|p| p.2).sum::<u64>() + b.freed,
                b.total
            );
            assert!(b.data > 0 && b.total > 0, "{b:?}");
        }

        shell.update(cx, |s, cx| s.toggle_app_parts(cx));
        cx.run_until_parked();
        assert_eq!(parts(cx), None);
    }
}
