//! The main window: connection banner, sidebar and the selected agent's or
//! shell's pane.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use chasm_client::{ConnState, Incompatible, View};
use chasm_core::channel::ChannelPaths;
use chasm_model::{ActionId, RunSeq, TerminalId};
use chasm_protocol::{
    ActResult, Action, Created, DaemonPhase, Key, Refusal, TerminalLifecycle, Topic, WorktreeRef,
};
use chasm_shim_protocol::Rgb;
use chasm_terminal_view::{TerminalPane, TerminalPaneEvent, TerminalTheme};
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable,
    FontWeight, KeyBinding, Render, SharedString, Subscription, Task, Window, actions, div,
    prelude::*, px,
};

use crate::actions::Actions;
use crate::actions::draft::describe;
use crate::chat::ChatView;
use crate::new_worktree::{NewWorktree, SheetEvent};
use crate::sidebar::{self, Mark, SidebarEvent, SidebarModel};
use crate::style;
use crate::sync::ui_state::{Selection, UiState};
use crate::sync::{Acked, Lease, SyncHub};

actions!(shell, [NewAgent, NewWorktreeAgent, Quit]);

/// Binds the window's keys. ⌃T and ⌃N reach the shell from the composer
/// too, over the editor's own uses of them, but not from a terminal, whose
/// program owns every Ctrl chord; ⌘T and ⌘N work everywhere.
pub fn init(cx: &mut App) {
    for ctx in [Some("Shell"), Some("Composer > Editor")] {
        cx.bind_keys([
            KeyBinding::new("cmd-t", NewAgent, ctx),
            KeyBinding::new("cmd-n", NewWorktreeAgent, ctx),
        ]);
    }
    let not_terminal = format!("Shell && !{}", chasm_terminal_view::KEY_CONTEXT);
    for ctx in [Some(not_terminal.as_str()), Some("Composer > Editor")] {
        cx.bind_keys([
            KeyBinding::new("ctrl-t", NewAgent, ctx),
            KeyBinding::new("ctrl-n", NewWorktreeAgent, ctx),
        ]);
    }
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    chasm_terminal_view::bind_keys(cx);
}

/// How long a selection waits before it is stored, so quick moves store
/// once.
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// A shell's live view, kept while the shell is listed so switching back
/// to it keeps its screen, scrollback and connection.
struct Mounted {
    run: RunSeq,
    pane: Entity<TerminalPane>,
    _events: Subscription,
}

/// What a shell did since it was last in view, judged from its `Index`
/// row against the values it had then.
#[derive(Clone, Copy, Debug)]
struct Seen {
    run: RunSeq,
    bell_seq: u64,
    activity_ms: i64,
    mark: Mark,
}

pub struct Shell {
    hub: Entity<SyncHub>,
    paths: ChannelPaths,
    index: Lease,
    workspace: Lease,
    model: SidebarModel,
    /// The `Index` view arrived at least once.
    loaded: bool,
    selected: Option<Selection>,
    /// The stored UI state was read, or the user changed it first.
    restored: bool,
    save: Option<Task<()>>,
    /// Session cwds resolved as chasmd resolves them.
    canonical: HashMap<String, PathBuf>,
    /// The selected session's conversation.
    chat: Option<Entity<ChatView>>,
    terminals: HashMap<TerminalId, Mounted>,
    seen: HashMap<TerminalId, Seen>,
    window_active: bool,
    /// The selection takes focus once its view exists.
    focus_selected: bool,
    focus: FocusHandle,
    /// A `NewSession` whose session is selected once created.
    new_agent: Option<ActionId>,
    /// A `CreateShell` whose shell is selected once created.
    new_shell: Option<ActionId>,
    /// `CloseTerminal`s waiting for their result.
    closing: HashMap<ActionId, TerminalId>,
    /// A worktree still being created after its sheet was dismissed.
    creating: Option<ActionId>,
    /// Why the last new agent wasn't created.
    notice: Option<String>,
    sheet: Option<(Entity<NewWorktree>, Subscription)>,
}

impl Shell {
    pub fn new(paths: ChannelPaths, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let (index, workspace) = hub.update(cx, |hub, cx| {
            (
                hub.acquire(Topic::Index {}, cx),
                hub.acquire(Topic::Workspace {}, cx),
            )
        });
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        cx.observe(&Actions::global(cx), |_, _, cx| cx.notify())
            .detach();
        cx.observe(index.cell(), |this, _, cx| this.index_changed(cx))
            .detach();
        cx.observe(workspace.cell(), |this, _, cx| this.workspace_changed(cx))
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            this.mark_seen();
            cx.notify();
        })
        .detach();
        let mut shell = Self {
            hub,
            paths,
            index,
            workspace,
            model: SidebarModel::default(),
            loaded: false,
            selected: None,
            restored: false,
            save: None,
            canonical: HashMap::new(),
            chat: None,
            terminals: HashMap::new(),
            seen: HashMap::new(),
            window_active: window.is_window_active(),
            focus_selected: false,
            focus,
            new_agent: None,
            new_shell: None,
            closing: HashMap::new(),
            creating: None,
            notice: None,
            sheet: None,
        };
        // A topic another view holds or that lingers already has its view.
        shell.index_changed(cx);
        shell.workspace_changed(cx);
        shell
    }

    fn index_changed(&mut self, cx: &mut Context<Self>) {
        let hub = self.hub.read(cx);
        let Some((View::Index(rows), current)) = hub.view(&self.index) else {
            cx.notify();
            return;
        };
        let mut cache = std::mem::take(&mut self.canonical);
        let mut resolved = HashMap::new();
        let model = SidebarModel::build(rows.values(), |cwd| {
            if let Some(path) = resolved.get(cwd) {
                return PathBuf::clone(path);
            }
            let path = match cache.remove(cwd) {
                Some(path) => path,
                None => match std::fs::canonicalize(cwd) {
                    Ok(path) => path,
                    // Unresolved paths are tried again next time.
                    Err(_) => return cwd.into(),
                },
            };
            resolved.insert(cwd.to_owned(), path.clone());
            path
        });
        // Only the cwds still in the index stay cached.
        self.canonical = resolved;
        let old = std::mem::replace(&mut self.model, model);
        self.loaded = true;
        if current {
            // Only chasmd's current word removes a shell: a stale view may
            // miss one created since, and its shim still answers.
            let runs: HashMap<TerminalId, RunSeq> =
                self.model.shells().map(|s| (s.id, s.run)).collect();
            self.terminals
                .retain(|id, mounted| runs.get(id) == Some(&mounted.run));
            self.seen.retain(|id, _| runs.contains_key(id));
            self.drop_gone_selection(Some(&old), cx);
        }
        self.update_marks();
        cx.notify();
    }

    /// Moves the selection off a shell chasmd no longer lists: to its
    /// neighbour in `old`, the model it was listed in, else to nothing.
    fn drop_gone_selection(&mut self, old: Option<&SidebarModel>, cx: &mut Context<Self>) {
        if !self.restored {
            return;
        }
        let Some(gone) = self.selected.and_then(Selection::terminal) else {
            return;
        };
        if self.model.shell(gone).is_some() {
            return;
        }
        let next = old.and_then(|old| old.after_removal(gone, &self.model));
        self.select(next, cx);
    }

    /// Follows the shells' bells and output, marking those not in view.
    fn update_marks(&mut self) {
        let in_view = self.in_view();
        for shell in self.model.shells() {
            let seen = self.seen.entry(shell.id).or_insert(Seen {
                run: shell.run,
                bell_seq: shell.bell_seq,
                activity_ms: shell.last_activity_ms,
                mark: Mark::None,
            });
            // A first sight or a new run is a baseline, not news.
            if seen.run != shell.run {
                *seen = Seen {
                    run: shell.run,
                    bell_seq: shell.bell_seq,
                    activity_ms: shell.last_activity_ms,
                    mark: Mark::None,
                };
            }
            // A shell's open view reports its bells itself, even while
            // chasmd is away; counting chasmd's too would mark one twice.
            let mounted = self
                .terminals
                .get(&shell.id)
                .is_some_and(|m| m.run == shell.run);
            if in_view == Some(shell.id) {
                seen.mark = Mark::None;
            } else if shell.bell_seq > seen.bell_seq && !mounted {
                seen.mark = Mark::Bell;
            } else if shell.last_activity_ms > seen.activity_ms && seen.mark == Mark::None {
                seen.mark = Mark::Activity;
            }
            // A restarted chasmd counts bells from 0 again.
            seen.bell_seq = shell.bell_seq;
            seen.activity_ms = seen.activity_ms.max(shell.last_activity_ms);
        }
    }

    /// The shell on screen: selected in the active window, with no sheet
    /// over it.
    fn in_view(&self) -> Option<TerminalId> {
        let id = self.selected?.terminal()?;
        (self.window_active && self.sheet.is_none()).then_some(id)
    }

    fn mark_seen(&mut self) {
        if let Some(id) = self.in_view()
            && let Some(seen) = self.seen.get_mut(&id)
        {
            seen.mark = Mark::None;
        }
    }

    fn mark(&self, id: TerminalId) -> Mark {
        self.seen.get(&id).map_or(Mark::None, |s| s.mark)
    }

    fn workspace_changed(&mut self, cx: &mut Context<Self>) {
        if self.restored {
            return;
        }
        let hub = self.hub.read(cx);
        if let Some((View::Workspace(blob), true)) = hub.view(&self.workspace) {
            let state = blob.as_deref().map(UiState::parse).unwrap_or_default();
            self.selected = state.selected;
            self.restored = true;
            self.focus_selected = true;
            // A shell closed while the app was away.
            let index_current = matches!(hub.view(&self.index), Some((View::Index(_), true)));
            self.mark_seen();
            if index_current {
                self.drop_gone_selection(None, cx);
            }
            cx.notify();
        }
    }

    fn select(&mut self, selection: Option<Selection>, cx: &mut Context<Self>) {
        self.focus_selected = true;
        if self.selected == selection {
            cx.notify();
            return;
        }
        // The draft left behind is saved now.
        if let Some(old) = self.selected.and_then(Selection::agent) {
            Actions::global(cx).update(cx, |a, cx| a.flush(old, cx));
        }
        self.selected = selection;
        self.mark_seen();
        // A selection made before the stored one arrived wins over it.
        self.restored = true;
        let blob = UiState {
            selected: selection,
        }
        .to_blob();
        self.save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                this.hub.update(cx, |hub, _| hub.store_ui_state(blob));
            });
        }));
        cx.notify();
    }

    fn sidebar_event(&mut self, event: SidebarEvent, cx: &mut Context<Self>) {
        match event {
            SidebarEvent::Select(selection) => self.select(Some(selection), cx),
            SidebarEvent::NewShell(worktree) => self.new_shell(worktree, cx),
            SidebarEvent::CloseShell(id) => self.close_shell(id, cx),
        }
    }

    fn new_shell(&mut self, worktree: WorktreeRef, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() || self.new_shell.is_some() {
            return;
        }
        self.notice = None;
        let action = Action::CreateShell { worktree };
        self.new_shell = Some(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    fn close_shell(&mut self, terminal: TerminalId, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() || self.closing.values().any(|t| *t == terminal) {
            return;
        }
        let action = Action::CloseTerminal { terminal };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.closing.insert(id, terminal);
        cx.notify();
    }

    /// Starts an agent where the selected one works.
    fn new_agent(&mut self, cx: &mut Context<Self>) {
        if !self.hub.read(cx).state().can_act() || self.new_agent.is_some() || self.sheet.is_some()
        {
            return;
        }
        let Some(target) = self.model.new_agent_target(self.selected) else {
            self.notice = Some("No project to start an agent in.".into());
            cx.notify();
            return;
        };
        let action = Action::NewSession {
            cwd: target.cwd,
            project: target.project,
        };
        self.notice = None;
        self.new_agent = Some(self.hub.update(cx, |hub, _| hub.act(action)));
        cx.notify();
    }

    fn new_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_some() || !self.hub.read(cx).state().can_act() {
            return;
        }
        let Some(project) = self.model.new_worktree_project(self.selected) else {
            self.notice = Some("No project to create a worktree in.".into());
            cx.notify();
            return;
        };
        let (id, name) = (project.id.clone(), project.name.clone());
        let sheet = cx.new(|cx| NewWorktree::new(id, name, window, cx));
        let subscription = cx.subscribe_in(&sheet, window, |this, _, event, _, cx| {
            match event {
                SheetEvent::Created(session) => this.select(Some(Selection::Agent(*session)), cx),
                SheetEvent::DismissedCreating(id) => this.creating = Some(*id),
                SheetEvent::Dismissed => {}
            }
            this.sheet = None;
            this.mark_seen();
            // Focus goes back to what is selected.
            this.focus_selected = true;
            cx.notify();
        });
        self.sheet = Some((sheet, subscription));
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        if self.creating == Some(acked.id) {
            self.creating = None;
            if let ActResult::Rejected { reason } = &acked.result {
                self.notice = Some(format!("No new worktree: {}", describe(reason)));
                cx.notify();
            }
            return;
        }
        if let Some(terminal) = self.closing.remove(&acked.id) {
            if let ActResult::Rejected { reason } = &acked.result {
                let name = self.model.shell(terminal).map_or("shell", |s| s.name());
                self.notice = Some(format!("Couldn't close {name}: {}", describe(reason)));
            }
            cx.notify();
            return;
        }
        if self.new_shell == Some(acked.id) {
            self.new_shell = None;
            match &acked.result {
                // A replayed result may name a shell closed since.
                ActResult::Done {
                    created: Some(Created::Terminal { terminal }),
                    ..
                } if self.index_lacks(*terminal, cx) => {}
                ActResult::Done {
                    created: Some(Created::Terminal { terminal }),
                    ..
                } => self.select(Some(Selection::Terminal(*terminal)), cx),
                ActResult::Done { .. } => {}
                ActResult::Rejected { reason } => {
                    self.notice = Some(format!("No new shell: {}", describe(reason)));
                }
            }
            cx.notify();
            return;
        }
        if self.new_agent != Some(acked.id) {
            return;
        }
        self.new_agent = None;
        match &acked.result {
            ActResult::Done {
                created: Some(Created::Session { session }),
                ..
            } => self.select(Some(Selection::Agent(*session)), cx),
            ActResult::Done { .. } => {}
            ActResult::Rejected { reason } => {
                self.notice = Some(format!("No new agent: {}", describe(reason)));
            }
        }
        cx.notify();
    }

    /// Whether the current `Index` has no row for `terminal`. chasmd
    /// publishes a new shell's row before its result, and the hub applies
    /// it before telling views, so this holds even before
    /// [`Self::index_changed`] runs.
    fn index_lacks(&self, terminal: TerminalId, cx: &App) -> bool {
        match self.hub.read(cx).view(&self.index) {
            Some((View::Index(rows), true)) => !rows.contains_key(&Key::Terminal { id: terminal }),
            _ => false,
        }
    }

    /// Opens the selected shell's view when it has none for its current
    /// run. A view outlives its shell's exit, so its last screen stays.
    fn mount_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.and_then(Selection::terminal) else {
            return;
        };
        let Some(row) = self.model.shell(id) else {
            return;
        };
        let run = row.run;
        if self.terminals.get(&id).is_some_and(|m| m.run != run) {
            self.terminals.remove(&id);
        }
        // A starting shell has no shim to attach to yet.
        if self.terminals.contains_key(&id) || row.lifecycle != (TerminalLifecycle::Running {}) {
            return;
        }
        let paths = self.paths.clone();
        let pane = cx.new(|cx| {
            let mut pane = TerminalPane::open(paths, id, run, window, cx);
            pane.set_theme(theme(), cx);
            pane
        });
        let events = cx.subscribe(&pane, move |this, _, event, cx| match event {
            // The shim keeps a hidden view the owner until another takes
            // over, so only the selected shell may set the clipboard.
            TerminalPaneEvent::Clipboard(text) => {
                if this.selected == Some(Selection::Terminal(id)) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }
            }
            TerminalPaneEvent::Bell => {
                if this.in_view() != Some(id)
                    && let Some(seen) = this.seen.get_mut(&id)
                {
                    seen.mark = Mark::Bell;
                    cx.notify();
                }
            }
            TerminalPaneEvent::Notify { .. } => {}
        });
        self.terminals.insert(
            id,
            Mounted {
                run,
                pane,
                _events: events,
            },
        );
    }

    /// Gives focus to the selection once, when its view exists.
    fn focus_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_selected || self.sheet.is_some() {
            return;
        }
        let handle = match self.selected {
            Some(Selection::Terminal(id)) => match self.terminals.get(&id) {
                Some(mounted) => mounted.pane.focus_handle(cx),
                // Waits for the shell to start or a current index, with
                // the window's keys, not the last terminal's.
                None if self.model.shell(id).is_some_and(|s| s.is_live())
                    || !self.index_current(cx) =>
                {
                    if !self.focus.is_focused(window) {
                        window.focus(&self.focus, cx);
                    }
                    return;
                }
                None => self.focus.clone(),
            },
            Some(Selection::Agent(_)) => match &self.chat {
                Some(chat) => chat.read(cx).composer_focus(cx),
                None => return,
            },
            None => self.focus.clone(),
        };
        self.focus_selected = false;
        window.focus(&handle, cx);
    }

    fn index_current(&self, cx: &App) -> bool {
        matches!(
            self.hub.read(cx).view(&self.index),
            Some((View::Index(_), true))
        )
    }

    fn banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let held = Actions::global(cx).read(cx).close_held().map(str::to_owned);
        if held.is_none()
            && let Some(notice) = &self.notice
        {
            return Some(
                strip(style::fail(), notice.clone(), None)
                    .child(button("dismiss-notice", "Dismiss").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.notice = None;
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            );
        }
        let state = self.hub.read(cx).state();
        let (tone, message, retry) = match state.conn() {
            ConnState::Ready if state.daemon_ready() => {
                return held.map(|held| strip(style::wait(), held, None).into_any_element());
            }
            ConnState::Ready => {
                let progress = match &self.model.daemon {
                    Some(DaemonPhase::Recovering { done, total }) if *total > 0 => {
                        format!(" ({done}/{total})")
                    }
                    _ => String::new(),
                };
                (
                    style::wait(),
                    format!("chasmd is recovering sessions{progress}. Read-only until it is done."),
                    false,
                )
            }
            ConnState::Incompatible(Incompatible::Refused(Refusal::UiLocked {})) => (
                style::wait(),
                "Another Chasm window is connected to this channel.".to_owned(),
                true,
            ),
            ConnState::Incompatible(reason) => (
                style::fail(),
                format!("chasmd refused this app: {reason:?}"),
                true,
            ),
            ConnState::Synchronizing => (style::muted(), "Syncing with chasmd…".to_owned(), false),
            _ if !state.welcomed() && state.error().is_none() => {
                (style::muted(), "Connecting to chasmd…".to_owned(), false)
            }
            _ if state.welcomed() => (
                style::wait(),
                "Lost connection to chasmd. Reconnecting; open shells keep working, but agents, \
                 and creating or closing shells, wait until it is back."
                    .to_owned(),
                state.error().is_some(),
            ),
            _ => (
                style::fail(),
                "Cannot connect to chasmd. Retrying.".to_owned(),
                true,
            ),
        };
        let detail = state.error().map(|e| SharedString::from(e.to_owned()));
        // The held close's notice keeps the connection's Retry, which a
        // save may need first.
        let (tone, message) = match held {
            Some(held) => (style::wait(), held),
            None => (tone, message),
        };
        Some(
            strip(tone, message, detail)
                .children(retry.then(|| {
                    button("retry", "Retry").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.hub.update(cx, |hub, cx| hub.retry(cx))
                    }))
                }))
                .into_any_element(),
        )
    }

    fn pane(&self, cx: &Context<Self>) -> Div {
        let pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(style::bg());
        match self.selected {
            None => pane
                .items_center()
                .justify_center()
                .child(placeholder("Select an agent or a shell")),
            Some(Selection::Agent(id)) => self.agent_pane(pane, id, cx),
            Some(Selection::Terminal(id)) => self.shell_pane(pane, id, cx),
        }
    }

    fn agent_pane(&self, pane: Div, id: chasm_model::SessionId, cx: &Context<Self>) -> Div {
        let can_act = self.hub.read(cx).state().can_act();
        let agent = self.model.agent(id);
        let (tag, color) = match agent {
            Some(a) => sidebar::status_tag(&a.status),
            None => ("not live", style::faint()),
        };
        let title = agent.map_or_else(
            || format!("Session {}", sidebar::model::short_id(id)),
            |a| a.title.clone(),
        );
        let header = div()
            .flex_none()
            .h(px(44.))
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(style::border())
            .child(sidebar::status_dot(color, false))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(14.))
                    .text_color(style::text())
                    .child(title),
            )
            .child(div().text_size(px(12.)).text_color(color).child(tag))
            .child(div().flex_1())
            .children((!can_act).then(read_only));
        let body = match &self.chat {
            Some(chat) => chat.clone().into_any_element(),
            None => div().flex_1().into_any_element(),
        };
        pane.child(header).child(body)
    }

    /// A shell's pane: a header with what it runs and where, then its
    /// terminal.
    fn shell_pane(&self, pane: Div, id: TerminalId, cx: &Context<Self>) -> Div {
        let can_act = self.hub.read(cx).state().can_act();
        let row = self.model.shell(id);
        let mounted = self.terminals.get(&id);
        let name = row.map_or("shell", |r| r.name()).to_owned();
        let path = row
            .and_then(|r| r.cwd.clone().or_else(|| Some(r.worktree.path.clone())))
            .map(|p| sidebar::tilde(&p))
            .unwrap_or_default();
        let tag = row.and_then(|r| sidebar::shell_tag(&r.lifecycle));
        let closing = self.closing.values().any(|t| *t == id);
        let close = sidebar::small_button("close-pane".into(), "Close", can_act && !closing).when(
            can_act && !closing,
            |b| {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.close_shell(id, cx)))
            },
        );
        let header = div()
            .flex_none()
            .h(px(32.))
            .pl(px(12.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(style::border())
            .bg(style::panel())
            .whitespace_nowrap()
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .font_family(style::MONO)
                    .text_color(style::muted())
                    .child(">_"),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .font_family(style::MONO)
                    .text_color(style::strong())
                    .child(SharedString::from(name)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .font_family(style::MONO)
                    .text_color(style::faint())
                    .child(SharedString::from(path)),
            )
            .children(tag.map(|(tag, color)| {
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(color)
                    .child(SharedString::from(tag))
            }))
            .child(close);
        let body = match (mounted, row.map(|r| &r.lifecycle)) {
            (Some(mounted), _) => div()
                .flex_1()
                .min_h_0()
                .px(px(12.))
                .pt(px(8.))
                .pb(px(10.))
                .bg(style::well())
                .child(mounted.pane.clone()),
            (None, lifecycle) => {
                let text = match lifecycle {
                    _ if !self.loaded => "Loading…".to_owned(),
                    None => "This shell is gone.".to_owned(),
                    Some(TerminalLifecycle::Starting {} | TerminalLifecycle::Running {}) => {
                        "Starting shell…".to_owned()
                    }
                    Some(TerminalLifecycle::Exited { status, signal }) => match (status, signal) {
                        (_, Some(signal)) => format!("The shell was killed by signal {signal}."),
                        (Some(status), None) => format!("The shell exited with status {status}."),
                        (None, None) => "The shell exited.".to_owned(),
                    },
                    Some(TerminalLifecycle::Failed { message }) => {
                        format!("The shell failed: {message}")
                    }
                };
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(style::well())
                    .child(placeholder(text))
            }
        };
        pane.child(header).child(body)
    }
}

/// The terminal's colours on the app's dark background.
fn theme() -> TerminalTheme {
    let well = style::well();
    let well = Rgb {
        r: (well.r * 255.).round() as u8,
        g: (well.g * 255.).round() as u8,
        b: (well.b * 255.).round() as u8,
    };
    TerminalTheme {
        background: well,
        cursor_text: well,
        ..TerminalTheme::default()
    }
}

fn placeholder(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .text_color(style::faint())
        .child(text.into())
}

/// Marks a pane whose daemon actions are unavailable.
fn read_only() -> Div {
    div()
        .flex_none()
        .px(px(7.))
        .rounded(px(9.))
        .border_1()
        .border_color(style::edge())
        .text_size(px(10.5))
        .text_color(style::muted())
        .child("read-only")
}

/// A line across the window's top, about the connection or a failure.
fn strip(tone: gpui::Rgba, message: String, detail: Option<SharedString>) -> gpui::Stateful<Div> {
    div()
        .id("banner")
        .flex_none()
        .flex()
        .items_start()
        .gap_3()
        .px_4()
        .py_2()
        .bg(style::panel2())
        .border_b_1()
        .border_color(style::border())
        .child(div().mt(px(5.)).child(sidebar::status_dot(tone, false)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(style::text())
                        .child(message),
                )
                .children(detail.map(|d| {
                    div()
                        .id("banner-detail")
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .text_size(px(11.))
                        .font_family(style::MONO)
                        .text_color(style::muted())
                        .child(d)
                })),
        )
}

fn button(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(10.))
        .py(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(style::edge())
        .text_size(px(12.))
        .text_color(style::text())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .child(label)
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let agent = self.selected.and_then(Selection::agent);
        if self.chat.as_ref().map(|c| c.read(cx).session()) != agent {
            self.chat = agent.map(|id| cx.new(|cx| ChatView::new(id, window, cx)));
        }
        self.mount_selected(window, cx);
        self.focus_selection(window, cx);
        let this = cx.entity().downgrade();
        let props = sidebar::Props {
            loaded: self.loaded,
            selected: self.selected,
            can_act: self.hub.read(cx).state().can_act(),
            mark: &|id| self.mark(id),
        };
        let sidebar = sidebar::render(&self.model, &props, move |event, _, cx| {
            let _ = this.update(cx, |this, cx| this.sidebar_event(event, cx));
        });
        div()
            .key_context("Shell")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NewAgent, _, cx| this.new_agent(cx)))
            .on_action(
                cx.listener(|this, _: &NewWorktreeAgent, window, cx| this.new_worktree(window, cx)),
            )
            .on_action(|_: &Quit, window, cx| {
                if Actions::window_should_close(window, cx) {
                    window.remove_window();
                }
            })
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(style::bg())
            .text_color(style::text())
            .children(self.banner(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(sidebar)
                    .child(self.pane(cx)),
            )
            .children(self.sheet.as_ref().map(|(sheet, _)| sheet.clone()))
    }
}
